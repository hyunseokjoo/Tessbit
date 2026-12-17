//! Offline token counting with OpenAI's `o200k_base` BPE (ranks embedded in the crate).
use std::sync::OnceLock;
use tiktoken_rs::CoreBPE;

pub const TOKENIZER: &str = "o200k_base";
pub const TOKENIZER_VERSION: &str = "tiktoken-rs 0.12.1";

// ponytail: preflight-free 64 KiB pieces peaked below 54 MiB RSS (52 MiB tokenizer init); cap pieces at 64 KiB.
const MAX_TOKEN_SPAN_BYTES: usize = 64 * 1024;

pub(crate) fn check_token_spans(input: &str, output: &str) -> Result<(), Unmeasured> {
    static SCANNER: OnceLock<Result<fancy_regex::Regex, Unmeasured>> = OnceLock::new();
    let scanner = SCANNER
        .get_or_init(|| compile_pre_tokenizer(tiktoken_rs::O200K_BASE_PAT_STR))
        .as_ref()
        .map_err(Clone::clone)?;
    check_token_spans_with(scanner, input, output)
}

fn compile_pre_tokenizer(pattern: &str) -> Result<fancy_regex::Regex, Unmeasured> {
    fancy_regex::Regex::new(pattern)
        .map_err(|error| Unmeasured::PreTokenizationFailed(error.to_string()))
}

fn check_token_spans_with(
    scanner: &fancy_regex::Regex,
    input: &str,
    output: &str,
) -> Result<(), Unmeasured> {
    for text in [input, output] {
        for span in scanner.find_iter(text) {
            let span =
                span.map_err(|error| Unmeasured::PreTokenizationFailed(error.to_string()))?;
            if span.as_str().len() > MAX_TOKEN_SPAN_BYTES {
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
}
