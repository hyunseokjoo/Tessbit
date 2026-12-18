use std::io::{self, Write};

mod large;
/// Consecutive duplicate log lines, preserving line endings and byte size.
#[derive(Debug, Default, Clone, Copy)]
pub struct LogBit;

impl super::Bit for LogBit {
    fn filter(&self, input: &[u8], mut output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input) {
            Ok(text) => {
                write_runs(text, &mut output)?;
            }
            Err(_) => output.write_all(input)?,
        }
        Ok(())
    }

    fn filter_large(&self, input: &mut dyn io::Read, mut output: &mut dyn Write) -> io::Result<()> {
        large::filter(input, &mut output)?;
        Ok(())
    }
}

fn split_line(line: &str) -> (&str, &str) {
    if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else {
        (line, "")
    }
}

pub(super) fn write_runs(text: &str, out: &mut impl Write) -> io::Result<usize> {
    let mut written = 0;
    let mut lines = text.split_inclusive('\n').peekable();
    let mut offset = 0;
    while let Some(first) = lines.next() {
        let start = offset;
        offset += first.len();
        let (body, ending) = split_line(first);
        let mut last = ending;
        let mut count = 1;
        while let Some(&next) = lines.peek() {
            let (value, terminator) = split_line(next);
            if body != value || (!terminator.is_empty() && terminator != ending) {
                break;
            }
            lines.next();
            offset += next.len();
            last = terminator;
            count += 1;
        }
        if count > 1 {
            let suffix = format!(" ×{count}{last}");
            if body.len() + suffix.len() < offset - start {
                out.write_all(body.as_bytes())?;
                out.write_all(suffix.as_bytes())?;
                written += body.len() + suffix.len();
                continue;
            }
        }
        out.write_all(&text.as_bytes()[start..offset])?;
        written += offset - start;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shorten_runs_and_keep_final_ending() {
        for (text, expected) in [
            ("", ""),
            ("x\nx\n", "x\nx\n"),
            ("once", "once"),
            ("long line\nlong line", "long line ×2"),
            ("한글\r\n한글\r\n", "한글 ×2\r\n"),
            ("line one\r\nline one\n", "line one\r\nline one\n"),
        ] {
            let mut out = vec![];
            let written = write_runs(text, &mut out).unwrap();
            assert_eq!(written, expected.len());
            assert_eq!(out, expected.as_bytes());
        }
    }
}
