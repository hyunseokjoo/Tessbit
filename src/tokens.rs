//! Offline token counting with OpenAI's `o200k_base` BPE (ranks embedded in the crate).
use std::sync::OnceLock;
use tiktoken_rs::CoreBPE;

pub const TOKENIZER: &str = "o200k_base";
pub const TOKENIZER_VERSION: &str = "tiktoken-rs 0.12.1";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum Unmeasured {
    TokenizerUnavailable(String),
}

impl std::fmt::Display for Unmeasured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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
