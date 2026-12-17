mod json;
mod logs;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ByteCounts {
    pub input_bytes: u64,
    pub output_bytes: u64,
}

use std::io::{self, Read, Write};

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Mode {
    Pass,
    Logs,
    Json,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Logs => "logs",
            Self::Json => "json",
        }
    }
}

// Validate the whole input before changing any bytes. Larger streams pass through.
const MAX_INPUT: u64 = 8 * 1024 * 1024;

pub fn filter(mode: Mode, input: impl Read, output: impl Write) -> io::Result<ByteCounts> {
    filter_with_limit(mode, input, output, MAX_INPUT)
}

fn filter_with_limit(
    mode: Mode,
    mut input: impl Read,
    mut output: impl Write,
    limit: u64,
) -> io::Result<ByteCounts> {
    let (input_bytes, output_bytes) = if mode == Mode::Pass {
        let n = io::copy(&mut input, &mut output)?;
        (n, n)
    } else {
        let mut bytes = Vec::new();
        input.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
        let size = bytes.len() as u64;
        if size > limit {
            output.write_all(&bytes)?;
            let n = size + io::copy(&mut input, &mut output)?;
            (n, n)
        } else if let Ok(text) = std::str::from_utf8(&bytes) {
            let written = match mode {
                Mode::Logs => logs::write_runs(text, &mut output)?,
                Mode::Json => {
                    let compact = json::compact(text);
                    output.write_all(&compact)?;
                    compact.len()
                }
                Mode::Pass => unreachable!(),
            };
            (size, written as u64)
        } else {
            output.write_all(&bytes)?;
            (size, size)
        }
    };
    output.flush()?;
    Ok(ByteCounts {
        input_bytes,
        output_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_bytes_across_reads() {
        let mut out = vec![];
        let counts = filter(Mode::Pass, b"\xff\x00".chain(&b"\r\n"[..]), &mut out).unwrap();
        assert_eq!((counts.input_bytes, counts.output_bytes), (4, 4));
        assert_eq!(out, b"\xff\x00\r\n");
    }

    #[test]
    fn split_line_and_oversize_streams() {
        let mut out = vec![];
        let input = b"repeated\nrep".chain(&b"eated\n"[..]);
        let counts = filter(Mode::Logs, input, &mut out).unwrap();
        assert_eq!((counts.input_bytes, counts.output_bytes), (18, 13));
        assert_eq!(out, "repeated ×2\n".as_bytes());
        for mode in [Mode::Logs, Mode::Json] {
            let bytes = b"repeated\nrepeated\nmore";
            let mut out = vec![];
            let counts = filter_with_limit(mode, &bytes[..], &mut out, 18).unwrap();
            assert_eq!((counts.input_bytes, counts.output_bytes), (22, 22));
            assert_eq!(out, bytes);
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
