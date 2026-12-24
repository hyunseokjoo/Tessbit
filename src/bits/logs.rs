use std::collections::HashMap;
use std::io::{self, Write};

mod large;
mod rows;

#[derive(Debug, Default, Clone, Copy)]
pub struct LogBit;

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct TextBit;

impl super::Bit for LogBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        let Ok(text) = std::str::from_utf8(input) else {
            return output.write_all(input);
        };
        let plain = fold_repeats(text)?;
        let rows = match rows::fold(text)? {
            Some(rows) => refs(&rows)?,
            None => return output.write_all(&plain),
        };
        output.write_all(if rows.len() < plain.len() {
            &rows
        } else {
            &plain
        })
    }

    fn filter_large(&self, input: &mut dyn io::Read, mut output: &mut dyn Write) -> io::Result<()> {
        large::filter(input, &mut output)?;
        Ok(())
    }
}

impl super::Bit for TextBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input) {
            Ok(text) => output.write_all(&fold_repeats(text)?),
            Err(_) => output.write_all(input),
        }
    }

    fn filter_large(&self, input: &mut dyn io::Read, output: &mut dyn Write) -> io::Result<()> {
        LogBit.filter_large(input, output)
    }
}

fn fold_repeats(text: &str) -> io::Result<Vec<u8>> {
    let mut runs = Vec::new();
    write_runs(text, &mut runs)?;
    refs(&runs)
}

fn refs(runs: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    write_refs(
        std::str::from_utf8(runs).map_err(io::Error::other)?,
        &mut out,
    )?;
    Ok(out)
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

const MARK: &str = " lines repeat from: ";
const MIN_FOLD_LINES: usize = 6;
const MIN_FOLD_CHARS: usize = 120;
const MIN_QUOTE_CHARS: usize = 8;
const MAX_QUOTE_CHARS: usize = 60;

pub(super) fn refers(shown: &[u8]) -> bool {
    shown
        .windows(MARK.len())
        .any(|window| window == MARK.as_bytes())
}

pub(super) fn marked(text: &str) -> bool {
    text.contains(MARK) || text.contains("  x") && text.lines().any(rows::is_template)
}

fn quote(line: &str) -> &str {
    let body = line.trim();
    body.char_indices()
        .nth(MAX_QUOTE_CHARS)
        .map_or(body, |(end, _)| &body[..end])
}

fn excluded(lines: &[&str]) -> Vec<bool> {
    let mut diff = false;
    lines
        .iter()
        .map(|line| {
            let body = split_line(line).0;
            diff = body.starts_with("diff --git ") || diff && diff_line(body);
            diff || grep_line(body) || path_line(body)
        })
        .collect()
}

fn diff_line(body: &str) -> bool {
    body.is_empty()
        || body.starts_with([' ', '+', '-', '@', '\\'])
        || [
            "index ",
            "new file mode ",
            "deleted file mode ",
            "similarity index ",
            "rename from ",
            "rename to ",
            "old mode ",
            "new mode ",
            "Binary files ",
        ]
        .iter()
        .any(|prefix| body.starts_with(prefix))
}

fn grep_line(body: &str) -> bool {
    body.split_once(':').is_some_and(|(path, rest)| {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        !path.is_empty()
            && !path.contains(char::is_whitespace)
            && digits > 0
            && rest[digits..].starts_with([':', '-'])
    })
}

fn path_line(body: &str) -> bool {
    body.contains('/')
        && !body.contains("//")
        && body
            .chars()
            .all(|c| c.is_alphanumeric() || "_.@+-/".contains(c))
}

fn write_refs(text: &str, out: &mut dyn Write) -> io::Result<()> {
    if text.contains(MARK) {
        return out.write_all(text.as_bytes());
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let excluded = excluded(&lines);
    let mut folded = vec![false; lines.len()];
    let mut shown: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut i = 0;
    while i < lines.len() {
        let quote = quote(lines[i]);
        let len = match shown.get(quote) {
            Some(&(earlier, 1)) if quote.chars().count() >= MIN_QUOTE_CHARS => (0..)
                .take_while(|&k| {
                    earlier + k < i
                        && i + k < lines.len()
                        && lines[earlier + k] == lines[i + k]
                        && !excluded[earlier + k]
                        && !excluded[i + k]
                        && !folded[earlier + k]
                })
                .count(),
            _ => 0,
        };
        let segment = &lines[i..i + len];
        if len >= MIN_FOLD_LINES
            && segment
                .iter()
                .flat_map(|line| line.chars())
                .filter(|c| !c.is_whitespace())
                .count()
                >= MIN_FOLD_CHARS
        {
            let ending = split_line(segment[len - 1]).1;
            write!(out, "… {len}{MARK}{quote}{ending}")?;
            folded[i..i + len].fill(true);
            i += len;
            continue;
        }
        shown.entry(quote).or_insert((i, 0)).1 += 1;
        out.write_all(lines[i].as_bytes())?;
        i += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Bit;

    fn logs(text: &str) -> String {
        let mut out = vec![];
        TextBit.filter(text.as_bytes(), &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn restore(output: &str) -> String {
        let mut shown: Vec<&str> = vec![];
        let mut lines: Vec<&str> = vec![];
        for line in output.split_inclusive('\n') {
            let body = line.trim_end_matches(['\r', '\n']);
            match body
                .strip_prefix("… ")
                .and_then(|rest| rest.split_once(" lines repeat from: "))
            {
                Some((count, quoted)) => {
                    let at: Vec<usize> = (0..shown.len())
                        .filter(|&k| shown[k].trim().chars().take(60).eq(quoted.chars()))
                        .collect();
                    assert_eq!(at.len(), 1, "{quoted:?} must name one earlier line");
                    lines.extend(&shown[at[0]..at[0] + count.parse::<usize>().unwrap()]);
                }
                None => {
                    shown.push(line);
                    lines.push(line);
                }
            }
        }
        lines.concat()
    }

    fn block(name: &str, count: usize) -> String {
        (0..count)
            .map(|i| format!("{name} line {i}: could not resolve the workspace member\n"))
            .collect()
    }

    #[test]
    fn repeated_blocks_become_references_that_restore_the_input() {
        let error = block("error", 8);
        let input = format!(
            "== member alpha\n{error}finished alpha\n== member beta\n{error}finished beta\n== member gamma\n{error}"
        );
        let output = logs(&input);
        assert_eq!(
            output,
            format!(
                "== member alpha\n{error}finished alpha\n== member beta\n… 8 lines repeat from: error line 0: could not resolve the workspace member\nfinished beta\n== member gamma\n… 8 lines repeat from: error line 0: could not resolve the workspace member\n"
            )
        );
        assert_eq!(restore(&output), input);
        let crlf = input.replace('\n', "\r\n");
        assert_eq!(restore(&logs(&crlf)), crlf);
        assert!(logs(&crlf).len() < crlf.len());
    }

    #[test]
    fn generated_repeats_restore_byte_for_byte() {
        let pieces: Vec<String> = (0..5).map(|i| block(&format!("b{i}"), 3 + 2 * i)).collect();
        let mut seed = 7u64;
        for _ in 0..300 {
            let mut input = String::new();
            for _ in 0..12 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let piece = &pieces[(seed >> 33) as usize % pieces.len()];
                let skip = (seed >> 40) as usize % 3;
                input.extend(piece.split_inclusive('\n').skip(skip));
                input.push_str(&format!("separator {}\n", seed % 4));
            }
            if seed.is_multiple_of(2) {
                input.pop();
            }
            let mut runs = vec![];
            write_runs(&input, &mut runs).unwrap();
            let runs = String::from_utf8(runs).unwrap();
            let output = logs(&input);
            assert!(output.len() <= runs.len());
            assert_eq!(restore(&output), runs);
        }
    }

    #[test]
    fn ineligible_segments_stay_unchanged() {
        let six = block("error", 6);
        let first = six.lines().next().unwrap();
        let long = "a line that is long enough to count as text\n";
        let cycle = "first cycle line with enough text\nsecond cycle line with enough text\nthird cycle line with enough text\n".repeat(3);
        let diff = "diff --git a/f b/f\n@@ -1,8 +1,8 @@\n".to_string() + &block(" ctx", 8);
        let grep: String = (0..8)
            .map(|i| format!("src/f.rs:{i}:let value = compute_something();\n"))
            .collect();
        let paths: String = (0..8)
            .map(|i| format!("src/some/long/directory/file_{i}.rs\n"))
            .collect();
        for input in [
            format!("{first}\nx\n{six}y\n{six}"),
            format!("{six}x\n{first}\ny\n{six}"),
            format!("{}x\n{}", rows(6, 19), rows(6, 19)),
            format!("{}x\n{}", block("error", 5), block("error", 5)),
            format!("{}x\n{}", "   \n".repeat(6), "   \n".repeat(6)),
            format!("short\n{}x\nshort\n{}", block("e", 5), block("e", 5)),
            format!("{long}{long}"),
            cycle,
            format!("{diff}x\n{diff}"),
            format!("{grep}x\n{grep}"),
            format!("{paths}x\n{paths}"),
            format!("{six}… 6 lines repeat from: x\n{six}"),
        ] {
            let mut runs = vec![];
            write_runs(&input, &mut runs).unwrap();
            assert_eq!(logs(&input).as_bytes(), runs, "{input:?}");
        }
    }

    fn rows(count: usize, width: usize) -> String {
        (0..count)
            .map(|i| format!("{i}{}\n", "r".repeat(width - 1)))
            .collect()
    }

    #[test]
    fn quote_is_trimmed_to_sixty_characters_and_text_starts_at_120() {
        let line = format!("  \t{} tail that is cut off  \n", "é".repeat(58) + "ab");
        let block = format!("{line}{}", block("rest", 5));
        let input = format!("{block}x\n{block}");
        let output = logs(&input);
        let quote = "é".repeat(58) + "ab";
        assert_eq!(
            output,
            format!("{block}x\n… 6 lines repeat from: {quote}\n")
        );
        assert_eq!(restore(&output), input);
        let exact = rows(6, 20);
        let output = logs(&format!("{exact}x\n{exact}"));
        assert_eq!(
            output,
            format!("{exact}x\n… 6 lines repeat from: 0rrrrrrrrrrrrrrrrrrr\n")
        );
    }

    #[test]
    fn references_stop_before_folded_lines() {
        let c = block("c", 6);
        let a = block("a", 6);
        let input = format!("{c}{a}{a}{c}{a}{a}");
        let output = logs(&input);
        let to_a = "… 6 lines repeat from: a line 0: could not resolve the workspace member\n";
        let to_c = "… 12 lines repeat from: c line 0: could not resolve the workspace member\n";
        assert_eq!(output, format!("{c}{a}{to_a}{to_c}{to_a}"));
        assert_eq!(restore(&output), input);
    }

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
