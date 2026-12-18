mod json;
mod logs;
mod matches;

use crate::{Optimization, TOKENIZER, TOKENIZER_VERSION, Unmeasured, count_tokens};
use std::{
    borrow::Cow,
    io::{self, Read, Write},
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ByteCounts {
    pub input_bytes: u64,
    pub output_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filtered {
    pub bytes: ByteCounts,
    pub tokens: Result<Optimization, Unmeasured>,
    pub(crate) tokenizer: Option<(&'static str, &'static str)>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Mode {
    Pass,
    Logs,
    Json,
    Matches,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Logs => "logs",
            Self::Json => "json",
            Self::Matches => "matches",
        }
    }
}

// Exact token measurement and JSON transformation stay bounded by this limit.
const MAX_INPUT: u64 = 8 * 1024 * 1024;

pub fn filter(mode: Mode, input: impl Read, output: impl Write) -> io::Result<Filtered> {
    let mut result = filter_with_counter(mode, input, output, count_tokens)?;
    if result.tokens.is_ok() {
        result.tokenizer = Some((TOKENIZER, TOKENIZER_VERSION));
    }
    Ok(result)
}

/// Counts the whole input and final output after successful writes and flush.
/// Pass mode stays streaming and returns `Unmeasured::StreamingPass`.
/// o200k pre-token spans over 64 KiB are unmeasured.
pub fn filter_with_counter(
    mode: Mode,
    input: impl Read,
    output: impl Write,
    counter: impl FnMut(&str) -> Result<u64, Unmeasured>,
) -> io::Result<Filtered> {
    filter_with_limit(mode, input, output, MAX_INPUT, counter)
}

fn filter_with_limit(
    mode: Mode,
    mut input: impl Read,
    mut output: impl Write,
    limit: u64,
    mut counter: impl FnMut(&str) -> Result<u64, Unmeasured>,
) -> io::Result<Filtered> {
    let (size, reason) = if mode == Mode::Pass {
        let n = io::copy(&mut input, &mut output)?;
        (n, Unmeasured::StreamingPass)
    } else {
        let mut bytes = Vec::new();
        input.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
        let size = bytes.len() as u64;
        if size > limit {
            if mode == Mode::Logs {
                let bytes = logs::large(io::Cursor::new(bytes).chain(input), &mut output)?;
                output.flush()?;
                return Ok(Filtered {
                    bytes,
                    tokens: Err(Unmeasured::InputTooLarge),
                    tokenizer: None,
                });
            }
            output.write_all(&bytes)?;
            let n = size + io::copy(&mut input, &mut output)?;
            (n, Unmeasured::InputTooLarge)
        } else if let Ok(text) = std::str::from_utf8(&bytes) {
            let filtered = match mode {
                Mode::Logs if !text.contains('\n') => Cow::Borrowed(text.as_bytes()),
                Mode::Logs => {
                    let mut compact = Vec::with_capacity(bytes.len());
                    logs::write_runs(text, &mut compact)?;
                    Cow::Owned(compact)
                }
                Mode::Json => json::compact(text),
                Mode::Matches => matches::compact(text),
                Mode::Pass => unreachable!(),
            };
            output.write_all(&filtered)?;
            output.flush()?;
            let tokens = (|| {
                let final_text =
                    std::str::from_utf8(&filtered).map_err(|_| Unmeasured::InvalidUtf8)?;
                crate::tokens::check_token_spans(text, final_text)?;
                Ok(Optimization {
                    input_tokens: counter(text)?,
                    output_tokens: counter(final_text)?,
                })
            })();
            return Ok(Filtered {
                bytes: ByteCounts {
                    input_bytes: size,
                    output_bytes: filtered.len() as u64,
                },
                tokens,
                tokenizer: None,
            });
        } else {
            output.write_all(&bytes)?;
            (size, Unmeasured::InvalidUtf8)
        }
    };
    output.flush()?;
    Ok(Filtered {
        bytes: ByteCounts {
            input_bytes: size,
            output_bytes: size,
        },
        tokens: Err(reason),
        tokenizer: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_bytes_across_reads() {
        let mut out = vec![];
        let counts = filter(Mode::Pass, b"\xff\x00".chain(&b"\r\n"[..]), &mut out).unwrap();
        assert_eq!(
            (counts.bytes.input_bytes, counts.bytes.output_bytes),
            (4, 4)
        );
        assert_eq!(out, b"\xff\x00\r\n");
    }

    #[test]
    fn split_line_and_oversize_streams() {
        let mut out = vec![];
        let input = b"repeated\nrep".chain(&b"eated\n"[..]);
        let counts = filter(Mode::Logs, input, &mut out).unwrap();
        assert_eq!(
            (counts.bytes.input_bytes, counts.bytes.output_bytes),
            (18, 13)
        );
        assert_eq!(out, "repeated ×2\n".as_bytes());
        for mode in [Mode::Logs, Mode::Json] {
            let bytes = b"repeated\nrepeated\nmore";
            let mut out = vec![];
            let counts = filter_with_limit(mode, &bytes[..], &mut out, 18, |_| {
                panic!("oversize streams must not be counted")
            })
            .unwrap();
            let expected: &[u8] = if mode == Mode::Logs {
                "repeated ×2\nmore".as_bytes()
            } else {
                bytes
            };
            assert_eq!(
                (counts.bytes.input_bytes, counts.bytes.output_bytes),
                (22, expected.len() as u64)
            );
            assert_eq!(counts.tokens, Err(Unmeasured::InputTooLarge));
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn processing_limit_is_inclusive() {
        for mode in [Mode::Logs, Mode::Json] {
            for text in ["", "x", "1234"] {
                let mut out = vec![];
                let mut calls = vec![];
                let filtered = filter_with_limit(mode, text.as_bytes(), &mut out, 4, |whole| {
                    calls.push(whole.to_owned());
                    Ok(1)
                })
                .unwrap();
                assert_eq!(calls, [text, text]);
                assert_eq!(out, text.as_bytes());
                assert!(filtered.tokens.is_ok());
            }
            let mut out = vec![];
            let filtered = filter_with_limit(mode, &b"12345"[..], &mut out, 4, |_| {
                panic!("limit + 1 must not be counted")
            })
            .unwrap();
            assert_eq!(filtered.tokens, Err(Unmeasured::InputTooLarge));
            assert_eq!(out, b"12345");
            assert_eq!(
                filtered.bytes,
                ByteCounts {
                    input_bytes: 5,
                    output_bytes: 5
                }
            );
        }
    }

    #[test]
    fn failed_flush_does_not_return_counts() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        assert_eq!(
            filter(Mode::Pass, &b"x"[..], Broken).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
