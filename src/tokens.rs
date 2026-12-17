//! Offline token counting with OpenAI's `o200k_base` BPE (ranks embedded in the crate).
use std::sync::OnceLock;
use tiktoken_rs::CoreBPE;

pub const TOKENIZER: &str = "o200k_base";
pub const TOKENIZER_VERSION: &str = "tiktoken-rs 0.12.1";

// ponytail: preflight-free 64 KiB pieces peaked below 54 MiB RSS (52 MiB tokenizer init); cap pieces at 64 KiB.
const MAX_TOKEN_SPAN_BYTES: usize = 64 * 1024;

pub(crate) fn check_token_spans(input: &str, output: &str) -> Result<(), Unmeasured> {
    static SCANNER: OnceLock<(regex::Regex, regex::Regex)> = OnceLock::new();
    let (scanner, word_start) = SCANNER.get_or_init(|| {
        let (words, rest) = tiktoken_rs::O200K_BASE_PAT_STR
            .split_once(r"|\p{N}{1,3}|")
            .expect("pinned o200k number branch");
        let (symbols, _) = rest
            .split_once(r"|\s*[\r\n]+|")
            .expect("pinned o200k whitespace branch");
        let pattern = format!(
            r"(?P<word>{words})|\p{{N}}{{1,3}}|(?P<symbol>{symbols})|\s*[\r\n]+|(?P<space>\s+)"
        );
        (
            regex::Regex::new(&pattern).expect("regular o200k branches"),
            regex::Regex::new(r"^[\p{L}\p{M}]").expect("Unicode word start"),
        )
    });
    for text in [input, output] {
        let mut pending_space: Option<char> = None;
        for captures in scanner.captures_iter(text) {
            let span = captures.get(0).expect("whole match");
            let mut bytes = span.len();
            if let Some(c) = pending_space.take()
                && ((captures.name("word").is_some()
                    && c != '\r'
                    && c != '\n'
                    && word_start.is_match(span.as_str()))
                    || (captures.name("symbol").is_some() && c == ' '))
            {
                bytes += c.len_utf8();
            }
            // Emulate \s+(?!\S) without backtracking: leave its last space for the next piece.
            if captures.name("space").is_some() && span.end() < text.len() {
                let last = span
                    .as_str()
                    .chars()
                    .next_back()
                    .expect("nonempty whitespace");
                bytes -= last.len_utf8();
                pending_space = Some(last);
            }
            if bytes > MAX_TOKEN_SPAN_BYTES {
                return Err(Unmeasured::TokenSpanTooLong);
            }
        }
    }
    Ok(())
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
            Self::TokenizerUnavailable(why) => write!(f, "tokenizer unavailable: {why}"),
        }
    }
}

impl std::error::Error for Unmeasured {}

/// Counts tokens in `text`; special-token text is counted as plain text.
/// A tokenizer load failure is an `Err`, never 0.
pub fn count_tokens(text: &str) -> Result<u64, Unmeasured> {
    static BPE: OnceLock<Result<CoreBPE, String>> = OnceLock::new();
    match BPE.get_or_init(|| tiktoken_rs::o200k_base().map_err(|e| e.to_string())) {
        Ok(bpe) => Ok(bpe.encode_ordinary(text).len() as u64),
        Err(e) => Err(Unmeasured::TokenizerUnavailable(e.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_guard_matches_the_pinned_o200k_regex() {
        let reference = fancy_regex::Regex::new(tiktoken_rs::O200K_BASE_PAT_STR).unwrap();
        let mut cases = vec![
            "hello world ".repeat(8192),
            "Ab".repeat(65536),
            "1234567890".repeat(10000),
            format!("{}\n{}", "!".repeat(65536), "/".repeat(65535)),
            format!("!!{}", "\u{301}".repeat(32768)),
            "!\n".repeat(65536),
        ];
        for value in [
            "a", "A", "한", "\u{301}", "!", "/", " ", "\t", "\n", "\u{2003}", "Ⅷ", "ǅ", "ʰ",
        ] {
            for delta in [-1isize, 0, 1] {
                let count = (65536isize / value.len() as isize + delta) as usize;
                cases.push(value.repeat(count));
            }
        }
        for prefix in ["", " ", "  ", "\t", "\u{2003}", "!", "!!"] {
            for suffix in ["a", "!", "1", "\n", "\u{301}"] {
                cases.push(format!("{prefix}{}{suffix}", " ".repeat(65537)));
                cases.push(format!("{prefix}{}{suffix}", "a".repeat(65536)));
                cases.push(format!("{prefix}{}{suffix}", "\u{301}".repeat(32768)));
            }
        }
        for text in cases {
            let longest = reference
                .find_iter(&text)
                .map(|m| m.unwrap().as_str().len())
                .max()
                .unwrap_or(0);
            assert_eq!(
                check_token_spans(&text, "").is_ok(),
                longest <= MAX_TOKEN_SPAN_BYTES,
                "prefix {:?}, suffix {:?}, longest {longest}",
                &text[..text.floor_char_boundary(12.min(text.len()))],
                &text[text.ceil_char_boundary(text.len().saturating_sub(12))..]
            );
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
}
