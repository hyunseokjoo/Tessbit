mod vocabulary;

use rustc_hash::FxHashMap;
use std::{
    cell::RefCell,
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use tiktoken_rs::CoreBPE;
use vocabulary::short_ranks;

pub const TOKENIZER: &str = "o200k_base";
pub const TOKENIZER_VERSION: &str = "tiktoken-rs 0.12.1";

const MAX_TOKEN_SPAN_BYTES: usize = 64 * 1024;
const CORE_PIECE_BYTES: usize = 100;

static PREFER_CORE: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Counted {
    spans: HashMap<u64, Result<bool, Unmeasured>>,
    tokens: HashMap<u64, Result<u64, Unmeasured>>,
}

thread_local! {
    static COUNTED: RefCell<Option<Counted>> = const { RefCell::new(None) };
}

pub fn count_each_text_once<T>(run: impl FnOnce() -> T) -> T {
    COUNTED.set(Some(Counted::default()));
    let result = run();
    COUNTED.set(None);
    result
}

fn once<V: Clone>(
    text: &str,
    values: impl Fn(&mut Counted) -> &mut HashMap<u64, V>,
    measure: impl FnOnce() -> V,
) -> V {
    let known = COUNTED.with_borrow_mut(|counted| {
        let values = values(counted.as_mut()?);
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let key = hasher.finish();
        Some((key, values.get(&key).cloned()))
    });
    match known {
        None => measure(),
        Some((_, Some(value))) => value,
        Some((key, None)) => {
            let value = measure();
            COUNTED.with_borrow_mut(|counted| {
                counted
                    .as_mut()
                    .map(|counted| values(counted).insert(key, value.clone()))
            });
            value
        }
    }
}

fn pre_tokenizer() -> Result<&'static fancy_regex::Regex, Unmeasured> {
    static SCANNER: OnceLock<Result<fancy_regex::Regex, Unmeasured>> = OnceLock::new();
    SCANNER
        .get_or_init(|| compile_pre_tokenizer(tiktoken_rs::O200K_BASE_PAT_STR))
        .as_ref()
        .map_err(Clone::clone)
}

pub fn check_token_spans(input: &str, output: &str) -> Result<(), Unmeasured> {
    let scanner = pre_tokenizer()?;
    let has_long_piece = check_token_spans_with(scanner, input, output)?;
    if has_long_piece {
        PREFER_CORE.store(true, Ordering::Relaxed);
    }
    Ok(())
}

fn compile_pre_tokenizer(pattern: &str) -> Result<fancy_regex::Regex, Unmeasured> {
    fancy_regex::Regex::new(pattern)
        .map_err(|error| Unmeasured::PreTokenizationFailed(error.to_string()))
}

fn check_token_spans_with(
    scanner: &fancy_regex::Regex,
    input: &str,
    output: &str,
) -> Result<bool, Unmeasured> {
    let mut has_long_piece = false;
    for text in [input, output] {
        has_long_piece |= once(
            text,
            |counted| &mut counted.spans,
            || long_piece(scanner, text),
        )?;
    }
    Ok(has_long_piece)
}

fn long_piece(scanner: &fancy_regex::Regex, text: &str) -> Result<bool, Unmeasured> {
    let mut has_long_piece = false;
    for span in scanner.find_iter(text) {
        let span = span.map_err(|error| Unmeasured::PreTokenizationFailed(error.to_string()))?;
        has_long_piece |= span.as_str().len() >= CORE_PIECE_BYTES;
        if span.as_str().len() > MAX_TOKEN_SPAN_BYTES {
            return Err(Unmeasured::TokenSpanTooLong);
        }
    }
    Ok(has_long_piece)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Optimization {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Optimization {
    pub fn saved_tokens(self) -> i128 {
        i128::from(self.input_tokens) - i128::from(self.output_tokens)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum Unmeasured {
    StreamingPass,
    InputTooLarge,
    InvalidUtf8,
    TokenSpanTooLong,
    PreTokenizationFailed(String),
    TokenizerUnavailable(String),
}

impl std::fmt::Display for Unmeasured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StreamingPass => write!(f, "pass mode streams without token measurement"),
            Self::InputTooLarge => write!(f, "input exceeds processing limit"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8"),
            Self::TokenSpanTooLong => write!(
                f,
                "o200k pre-token span exceeds token counting limit ({MAX_TOKEN_SPAN_BYTES} bytes)"
            ),
            Self::PreTokenizationFailed(why) => write!(f, "pre-tokenization failed: {why}"),
            Self::TokenizerUnavailable(why) => write!(f, "tokenizer unavailable: {why}"),
        }
    }
}

impl std::error::Error for Unmeasured {}

fn core_count(text: &str) -> Result<u64, Unmeasured> {
    static BPE: OnceLock<Result<CoreBPE, String>> = OnceLock::new();
    match BPE.get_or_init(|| tiktoken_rs::o200k_base().map_err(|e| e.to_string())) {
        Ok(bpe) => Ok(bpe.encode_ordinary(text).len() as u64),
        Err(e) => Err(Unmeasured::TokenizerUnavailable(e.clone())),
    }
}

pub fn count_tokens(text: &str) -> Result<u64, Unmeasured> {
    once(text, |counted| &mut counted.tokens, || count(text))
}

fn count(text: &str) -> Result<u64, Unmeasured> {
    if PREFER_CORE.load(Ordering::Relaxed) {
        return core_count(text);
    }
    let scanner = pre_tokenizer().map_err(|why| match why {
        Unmeasured::PreTokenizationFailed(why) => Unmeasured::TokenizerUnavailable(why),
        other => other,
    })?;
    let mut pieces = Vec::new();
    for span in scanner.find_iter(text) {
        let span = span.map_err(|why| Unmeasured::PreTokenizationFailed(why.to_string()))?;
        let piece = span.as_str().as_bytes();
        if piece.len() >= CORE_PIECE_BYTES {
            PREFER_CORE.store(true, Ordering::Relaxed);
            return core_count(text);
        }
        pieces.push(piece);
    }
    let ranks = short_ranks()?;
    Ok(pieces
        .into_iter()
        .map(|piece| count_piece(piece, ranks))
        .sum())
}

fn count_piece(piece: &[u8], ranks: &FxHashMap<Vec<u8>, tiktoken_rs::Rank>) -> u64 {
    if ranks.contains_key(piece) {
        1
    } else {
        tiktoken_rs::byte_pair_split(piece, ranks).len() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_counts_equal_fresh_ones() {
        let long = "a".repeat(MAX_TOKEN_SPAN_BYTES + 1);
        let texts = ["", "one two\n", "one three\n", long.as_str()];
        let measure =
            || texts.map(|text| (count_tokens(text), check_token_spans(text, "one two\n")));
        let fresh = measure();
        assert_eq!(
            count_each_text_once(|| [measure(), measure()]),
            [fresh.clone(), fresh]
        );
    }

    #[test]
    fn whitespace_branch_boundaries_have_explicit_expected_results() {
        for (text, allowed) in [
            (format!("  !\u{301}{}", "!".repeat(65533)), false),
            (format!("  !{}", "a".repeat(65536)), true),
            (format!(" \t!{}", "a".repeat(65536)), false),
            (format!("\t !{}", "a".repeat(65536)), true),
            (format!("\u{2003}\u{2003}!{}", "a".repeat(65536)), false),
            (format!("\n!{}", "a".repeat(65536)), false),
            (format!("{}1", " ".repeat(65537)), true),
            (" ".repeat(65537), false),
            ("Ab".repeat(65536), true),
            ("1234567890".repeat(10000), true),
        ] {
            assert_eq!(check_token_spans(&text, "").is_ok(), allowed);
            assert_eq!(check_token_spans("", &text).is_ok(), allowed);
        }
    }

    #[test]
    fn pre_tokenizer_compile_and_iteration_errors_are_unmeasured() {
        assert!(matches!(
            compile_pre_tokenizer("("),
            Err(Unmeasured::PreTokenizationFailed(_))
        ));
        let scanner = fancy_regex::RegexBuilder::new("(x+x+)+(?>y)")
            .backtrack_limit(1)
            .build()
            .unwrap();
        for (input, output) in [("xxxxxxxxxxy", ""), ("", "xxxxxxxxxxy")] {
            assert!(matches!(
                check_token_spans_with(&scanner, input, output),
                Err(Unmeasured::PreTokenizationFailed(_))
            ));
        }
    }

    #[test]
    fn savings_preserve_the_full_signed_range() {
        for (input_tokens, output_tokens, saved) in [
            (100, 60, 40),
            (60, 60, 0),
            (60, 65, -5),
            (u64::MAX, 0, i128::from(u64::MAX)),
            (0, u64::MAX, -i128::from(u64::MAX)),
        ] {
            assert_eq!(
                Optimization {
                    input_tokens,
                    output_tokens,
                }
                .saved_tokens(),
                saved
            );
        }
    }

    #[test]
    fn unmeasured_reasons_have_distinct_descriptions() {
        for (reason, expected) in [
            (
                Unmeasured::StreamingPass,
                "pass mode streams without token measurement",
            ),
            (Unmeasured::InputTooLarge, "input exceeds processing limit"),
            (Unmeasured::InvalidUtf8, "invalid UTF-8"),
            (
                Unmeasured::PreTokenizationFailed("injected".into()),
                "pre-tokenization failed: injected",
            ),
            (
                Unmeasured::TokenSpanTooLong,
                "o200k pre-token span exceeds token counting limit (65536 bytes)",
            ),
            (
                Unmeasured::TokenizerUnavailable("test failure".into()),
                "tokenizer unavailable: test failure",
            ),
        ] {
            assert_eq!(reason.to_string(), expected);
        }
    }

    #[test]
    fn matches_python_tiktoken_reference() {
        let cases = [
            ("", 0),
            ("hello world", 2),
            ("안녕하세요, 토큰 세기", 7),
            ("🦀🚀👍🏽", 8),
            ("  a\n\n\tb  \r\n", 5),
            (
                "error: cannot find value `x` in this scope\n  --> src/main.rs:3:5\n",
                22,
            ),
        ];
        for (text, want) in cases {
            assert_eq!(count_tokens(text), Ok(want), "{text:?}");
        }
    }

    #[test]
    fn special_token_text_is_plain_text() {
        assert!(count_tokens("<|endoftext|>").unwrap() > 1);
    }

    #[test]
    fn short_piece_counts_match_core_for_unicode_and_synthetic_text() {
        let original = tiktoken_rs::o200k_base().unwrap();
        let scanner = compile_pre_tokenizer(tiktoken_rs::O200K_BASE_PAT_STR).unwrap();
        let ranks = short_ranks().unwrap();
        let mut texts = vec![
            "".into(),
            "hello world".into(),
            "안녕하세요, 토큰 세기".into(),
            "🦀🚀👍🏽".into(),
            "<|endoftext|> <|endofprompt|>".into(),
            "  a\n\n\tb  \r\n".into(),
            "-----\n-----\n".into(),
            "----- ×2\n".into(),
            "hello\nhello\n".into(),
            "hello ×2\n".into(),
        ];
        let atoms = [
            "A",
            "é",
            "a\u{301}",
            "한글",
            "你好",
            "🦀",
            "🚀",
            "👍🏽",
            "\r\n",
            "\t",
            " ",
            "1234567890",
            "don't",
            "İ",
            "ǅ",
            "مرحبا",
            "x/y",
        ];
        let mut state = 91u64;
        for _ in 0..512 {
            let mut text = String::new();
            for _ in 0..32 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                text.push_str(atoms[(state as usize >> 16) % atoms.len()]);
                text.push(' ');
            }
            texts.push(text);
        }
        for text in texts {
            let pieces: Vec<_> = scanner.find_iter(&text).map(|m| m.unwrap()).collect();
            assert!(pieces.iter().all(|p| p.as_str().len() < 100));
            let actual: u64 = pieces
                .iter()
                .map(|p| count_piece(p.as_str().as_bytes(), ranks))
                .sum();
            assert_eq!(
                actual,
                original.encode_ordinary(&text).len() as u64,
                "{text:?}"
            );
        }
    }

    #[test]
    fn long_piece_boundaries_keep_core_counts_and_span_failures() {
        let original = tiktoken_rs::o200k_base().unwrap();
        for size in [99, 100, 101, 65535, 65536, 65537] {
            for text in ["a".repeat(size), "é".repeat(size / 2)] {
                assert_eq!(
                    count_tokens(&text).unwrap(),
                    original.encode_ordinary(&text).len() as u64
                );
                let allowed = text.len() <= MAX_TOKEN_SPAN_BYTES;
                assert_eq!(check_token_spans(&text, "").is_ok(), allowed);
                assert_eq!(check_token_spans("", &text).is_ok(), allowed);
            }
        }
        for (text, expected) in [
            ("-----\n-----\n", 2),
            ("----- ×2\n", 4),
            ("hello\nhello\n", 4),
            ("hello ×2\n", 4),
        ] {
            assert_eq!(count_tokens(text), Ok(expected));
        }
    }
    #[test]
    fn long_piece_hint_uses_actual_byte_spans_on_both_sides() {
        let scanner = compile_pre_tokenizer(tiktoken_rs::O200K_BASE_PAT_STR).unwrap();
        for (text, expected) in [
            ("a".repeat(99), false),
            ("a".repeat(100), true),
            ("é".repeat(49), false),
            ("é".repeat(50), true),
            (format!("{}{{", " ".repeat(100)), false),
            (format!("{}{{", " ".repeat(101)), true),
        ] {
            assert_eq!(check_token_spans_with(&scanner, &text, ""), Ok(expected));
            assert_eq!(check_token_spans_with(&scanner, "", &text), Ok(expected));
        }
    }
}
