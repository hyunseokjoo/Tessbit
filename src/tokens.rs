//! Offline token counting with OpenAI's `o200k_base` BPE (ranks embedded in the crate).
use rustc_hash::FxHashMap;
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};
use tiktoken_rs::CoreBPE;

pub const TOKENIZER: &str = "o200k_base";
pub const TOKENIZER_VERSION: &str = "tiktoken-rs 0.12.1";

// ponytail: preflight-free 64 KiB pieces peaked below 54 MiB RSS (52 MiB tokenizer init); cap pieces at 64 KiB.
const MAX_TOKEN_SPAN_BYTES: usize = 64 * 1024;
// CoreBPE switches from array merges to a heap at this byte length.
const CORE_PIECE_BYTES: usize = 100;

// The filter preflight sees both original and candidate text before either count.
// Latching the long-piece hint avoids loading both dictionaries in a fresh CLI.
static PREFER_CORE: AtomicBool = AtomicBool::new(false);

fn pre_tokenizer() -> Result<&'static fancy_regex::Regex, Unmeasured> {
    static SCANNER: OnceLock<Result<fancy_regex::Regex, Unmeasured>> = OnceLock::new();
    SCANNER
        .get_or_init(|| compile_pre_tokenizer(tiktoken_rs::O200K_BASE_PAT_STR))
        .as_ref()
        .map_err(Clone::clone)
}

pub(crate) fn check_token_spans(input: &str, output: &str) -> Result<(), Unmeasured> {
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
        for span in scanner.find_iter(text) {
            let span =
                span.map_err(|error| Unmeasured::PreTokenizationFailed(error.to_string()))?;
            has_long_piece |= span.as_str().len() >= CORE_PIECE_BYTES;
            if span.as_str().len() > MAX_TOKEN_SPAN_BYTES {
                return Err(Unmeasured::TokenSpanTooLong);
            }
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

// Frozen rank-order bytes from the MIT-distributed tiktoken-rs 0.12.1 source
// archive, whose package includes assets/**/* under license = "MIT".
// The complete notices travel inside the asset and hence the release binary.
// Regenerate offline from that pinned archive (Python standard library only):
//
// python3 -B - /path/to/o200k_base.tiktoken assets/o200k_base.ranks <<'PYTHON'
// import base64, hashlib, pathlib, re, struct, sys
// raw = pathlib.Path(sys.argv[1]).read_bytes()
// assert hashlib.sha256(raw).hexdigest() == "446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d"
// source = pathlib.Path("src/tokens.rs").read_text()
// header = re.search(r'^const RANKS_HEADER: &str = r#"(.*?)"#;', source, re.M | re.S).group(1)
// payload = bytearray()
// for expected, line in enumerate(raw.splitlines()):
//     token, rank = line.split()
//     assert int(rank) == expected
//     token = base64.b64decode(token, validate=True)
//     payload += struct.pack("<H", len(token)) + token
// assert expected + 1 == 199998
// pathlib.Path(sys.argv[2]).write_bytes(header.encode() + b"\0" + payload)
// PYTHON
const RANKS_HEADER: &str = r#"Tessbit o200k_base rank-order encoding, version 1
Source: tiktoken-rs 0.12.1 assets/o200k_base.tiktoken
Upstream commit: 72a5a800651a1cea1ad609292446ba02c80e3bcd
Source SHA256: 446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d
Public source: https://openaipublic.blob.core.windows.net/encodings/o200k_base.tiktoken
Format: this header, NUL, 199998 entries of u16 LE length then token bytes; rank is entry index.

MIT License

Copyright (c) 2023 Roger Zurawicki
Copyright (c) 2022 OpenAI, Shantanu Jain

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"#;
const RANK_COUNT: usize = 199_998;
static RANKS_BYTES: &[u8] = include_bytes!("../assets/o200k_base.ranks");

fn load_ranks(data: &[u8]) -> Result<FxHashMap<Vec<u8>, tiktoken_rs::Rank>, String> {
    let mut rest = data
        .strip_prefix(RANKS_HEADER.as_bytes())
        .and_then(|r| r.strip_prefix(&[0]))
        .ok_or("invalid embedded o200k_base header")?;
    let mut ranks = FxHashMap::with_capacity_and_hasher(RANK_COUNT, Default::default());
    for rank in 0..RANK_COUNT {
        let (length, tail) = rest
            .split_at_checked(2)
            .ok_or("truncated o200k_base length")?;
        let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
        if !(1..=128).contains(&length) {
            return Err("invalid o200k_base token length".into());
        }
        let (token, tail) = tail
            .split_at_checked(length)
            .ok_or("truncated o200k_base token")?;
        if ranks
            .insert(token.to_vec(), rank as tiktoken_rs::Rank)
            .is_some()
        {
            return Err("duplicate o200k_base token".into());
        }
        rest = tail;
    }
    if !rest.is_empty() || (0..=255).any(|b| !ranks.contains_key(&[b][..])) {
        return Err("invalid o200k_base vocabulary".into());
    }
    Ok(ranks)
}

fn short_ranks() -> Result<&'static FxHashMap<Vec<u8>, tiktoken_rs::Rank>, Unmeasured> {
    static RANKS: OnceLock<Result<FxHashMap<Vec<u8>, tiktoken_rs::Rank>, String>> = OnceLock::new();
    RANKS
        // Keep the complete embedded notices, even under release optimization.
        .get_or_init(|| load_ranks(std::hint::black_box(RANKS_BYTES)))
        .as_ref()
        .map_err(|why| Unmeasured::TokenizerUnavailable(why.clone()))
}

fn core_count(text: &str) -> Result<u64, Unmeasured> {
    static BPE: OnceLock<Result<CoreBPE, String>> = OnceLock::new();
    match BPE.get_or_init(|| tiktoken_rs::o200k_base().map_err(|e| e.to_string())) {
        Ok(bpe) => Ok(bpe.encode_ordinary(text).len() as u64),
        Err(e) => Err(Unmeasured::TokenizerUnavailable(e.clone())),
    }
}

/// Counts tokens in text; special-token text is counted as ordinary text.
/// Uses the same o200k pattern, dictionary, and BPE merge priorities as CoreBPE.
/// A tokenizer load failure is an Err, never 0.
pub fn count_tokens(text: &str) -> Result<u64, Unmeasured> {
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
        // Public byte_pair_split lacks CoreBPE's >=100-byte heap path.
        // Preserve that path rather than applying quadratic splitting to long spans.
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
    fn frozen_vocabulary_matches_every_original_rank_and_byte() {
        use sha2::{Digest, Sha256};
        let ranks = load_ranks(RANKS_BYTES).unwrap();
        let original = tiktoken_rs::o200k_base().unwrap();
        assert_eq!(ranks.len(), RANK_COUNT);
        for (token, &rank) in &ranks {
            assert_eq!(
                *token,
                original.decode_bytes(&[rank]).unwrap(),
                "rank {rank}"
            );
        }
        assert_eq!(
            format!("{:x}", Sha256::digest(RANKS_BYTES)),
            "554e8f659f15b145e3111fe22e6c84b5df674f0087dc7fead8be49f680501b3f"
        );
    }

    #[test]
    fn malformed_vocabulary_is_an_error_never_a_count() {
        assert!(load_ranks(b"").is_err());
        assert!(load_ranks(&RANKS_BYTES[..RANKS_BYTES.len() - 1]).is_err());
        let mut trailing = RANKS_BYTES.to_vec();
        trailing.push(0);
        assert!(load_ranks(&trailing).is_err());
        let mut duplicate = RANKS_BYTES.to_vec();
        let start = RANKS_HEADER.len() + 1;
        duplicate[start + 5] = duplicate[start + 2];
        assert_eq!(
            load_ranks(&duplicate).unwrap_err(),
            "duplicate o200k_base token"
        );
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
