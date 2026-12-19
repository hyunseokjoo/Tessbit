mod diff;
mod engine;
mod git_branch;
mod git_status;
mod json;
mod logs;
mod ls_long;
mod matches;
mod paths;
mod read_blocks;
mod spool;
mod wc;

pub use diff::summary as diff_summary;
pub use engine::FilterEngine;
pub use json::JsonBit;
pub use logs::LogBit;

use crate::{Optimization, Unmeasured};
use std::io::{self, Read, Write};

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
    Paths,
    Diff,
    ReadBlocks,
    GitStatus,
    Wc,
    LsLong,
    GitBranch,
}

impl Mode {
    /// Every mode, in the order `filter --mode` lists them. A new mode goes
    /// here, in `name` and in `mode_bits`; the CLI picks it up from these.
    pub const ALL: [Self; 11] = [
        Self::Pass,
        Self::Logs,
        Self::Json,
        Self::Matches,
        Self::Paths,
        Self::Diff,
        Self::ReadBlocks,
        Self::GitStatus,
        Self::Wc,
        Self::LsLong,
        Self::GitBranch,
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Logs => "logs",
            Self::Json => "json",
            Self::Matches => "matches",
            Self::Paths => "paths",
            Self::Diff => "diff",
            Self::ReadBlocks => "read-blocks",
            Self::GitStatus => "git-status",
            Self::Wc => "wc",
            Self::LsLong => "ls-long",
            Self::GitBranch => "git-branch",
        }
    }
}

// Exact token measurement and JSON transformation stay bounded by this limit.
const MAX_INPUT: u64 = 8 * 1024 * 1024;

/// A transform in an ordered pipeline. Implementations write one candidate and
/// propagate I/O errors; they do not choose output or report per-stage savings.
///
/// Large-input support is opt-in and must use bounded buffers. Its default is a
/// streaming identity transform, so bounded-only Bits safely pass large input.
/// The engine owns original recovery, final protection, writes and final flush.
pub trait Bit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()>;

    /// Used when the original input exceeds 8 MiB, even if a prior Bit shrank it.
    fn filter_large(&self, input: &mut dyn Read, output: &mut dyn Write) -> io::Result<()> {
        io::copy(input, output)?;
        Ok(())
    }
}

/// Protection applied once, to the complete original and final candidate.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum OutputGuard {
    /// Never grow bytes; when measurable also reject growth in o200k_base tokens.
    #[default]
    Tokens,
    /// Diagnostic byte-only protection. Measured token savings may be negative.
    Bytes,
}

// Mode is the existing CLI adapter and the built-in registration point. Future
// pattern modules implement Bit and add their explicit mode here; composition
// callers instead supply an ordered &[&dyn Bit] to FilterEngine::new.
fn mode_bits(mode: Mode) -> &'static [&'static dyn Bit] {
    match mode {
        Mode::Pass => &[],
        Mode::Logs => &[&LogBit],
        Mode::Json => &[&JsonBit],
        // Read-blocks folds counted bodies (`validate({22..37})`) inside a range.
        Mode::Matches => &[&matches::MatchesBit, &read_blocks::ReadBlocksBit],
        // Read-blocks still folds counted runs in mixed output that paths passes through.
        Mode::Paths => &[&paths::PathsBit, &read_blocks::ReadBlocksBit],
        Mode::Diff => &[&diff::DiffBit],
        Mode::ReadBlocks => &[&read_blocks::ReadBlocksBit],
        Mode::GitStatus => &[&git_status::GitStatusBit, &read_blocks::ReadBlocksBit],
        Mode::Wc => &[&wc::WcBit],
        Mode::LsLong => &[&ls_long::LsLongBit],
        Mode::GitBranch => &[&git_branch::GitBranchBit],
    }
}

pub fn filter(mode: Mode, input: impl Read, output: impl Write) -> io::Result<Filtered> {
    FilterEngine::new(mode_bits(mode)).filter(input, output)
}

/// Diagnostic byte-guard path preserving whole-text measurement after successful
/// writes and flush, including signed negative savings. The normal `filter`
/// entry point uses token protection. Pass mode stays streaming and unmeasured.
pub fn filter_with_counter(
    mode: Mode,
    input: impl Read,
    output: impl Write,
    counter: impl FnMut(&str) -> Result<u64, Unmeasured>,
) -> io::Result<Filtered> {
    FilterEngine::new(mode_bits(mode))
        .with_guard(OutputGuard::Bytes)
        .filter_with_counter(input, output, counter)
}

#[cfg(test)]
fn filter_with_limit(
    mode: Mode,
    input: impl Read,
    output: impl Write,
    limit: u64,
    counter: impl FnMut(&str) -> Result<u64, Unmeasured>,
) -> io::Result<Filtered> {
    FilterEngine::new(mode_bits(mode))
        .with_guard(OutputGuard::Bytes)
        .filter_with_limit(input, output, limit, counter)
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
