//! Lossless runs of lines that differ only in counters, as in generated
//! registrations, fixtures and tables. Five or more adjacent lines with the
//! same text outside their digit runs, where each digit run steps by -1, 0 or
//! +1 per line, keep their first and last line. The lines between become one
//! `… N lines: ` line whose varying numbers read as bash brace ranges, e.g.
//! `shortcut{01..34}`. Input with a line starting `… ` passes through, and a
//! run whose text already holds `{<digits>..` stays literal, so every marker
//! expands to exactly the lines it replaced.

use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct ReadBlocksBit;

impl super::Bit for ReadBlocksBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input) {
            Ok(text) => output.write_all(compact(text).as_bytes()),
            Err(_) => output.write_all(input),
        }
    }
}

const MARKER: &str = "… ";
const MIN_RUN: usize = 5;

/// Text between digit runs (the last one holds the line ending) and the runs.
struct Line<'a> {
    literals: Vec<&'a str>,
    numbers: Vec<&'a str>,
}

fn split(line: &str) -> Line<'_> {
    let (mut literals, mut numbers) = (Vec::new(), Vec::new());
    let (mut start, mut i) = (0, 0);
    let bytes = line.as_bytes();
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let end = i + bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
            literals.push(&line[start..i]);
            numbers.push(&line[i..end]);
            (start, i) = (end, end);
        } else {
            i += 1;
        }
    }
    literals.push(&line[start..]);
    Line { literals, numbers }
}

fn step(a: &str, b: &str) -> Option<i8> {
    if a == b {
        return Some(0);
    }
    let (a, b): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
    match b.checked_sub(a) {
        Some(1) => Some(1),
        _ if a.checked_sub(b) == Some(1) => Some(-1),
        _ => None,
    }
}

fn steps(a: &Line, b: &Line) -> Option<Vec<i8>> {
    if a.literals != b.literals {
        return None;
    }
    a.numbers
        .iter()
        .zip(&b.numbers)
        .map(|(a, b)| step(a, b))
        .collect()
}

/// True when the text already looks like a brace range a reader would expand.
fn has_range(line: &str) -> bool {
    line.match_indices('{').any(|(i, _)| {
        let rest = &line[i + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && rest[digits..].starts_with("..")
    })
}

/// The marker for `middle`, or None when a varying column mixes zero-padded
/// and natural widths (bash would expand it differently).
fn marker(middle: &[Line], steps: &[i8]) -> Option<String> {
    let (first, last) = (&middle[0], &middle[middle.len() - 1]);
    let mut out = format!("{MARKER}{} lines: ", middle.len());
    for (p, &step) in steps.iter().enumerate() {
        out.push_str(first.literals[p]);
        if step == 0 {
            out.push_str(first.numbers[p]);
            continue;
        }
        let column = || middle.iter().map(|line| line.numbers[p]);
        let natural = column().all(|n| n == "0" || !n.starts_with('0'));
        let width = first.numbers[p].len();
        if !natural && !column().all(|n| n.len() == width) {
            return None;
        }
        out.push_str(&format!("{{{}..{}}}", first.numbers[p], last.numbers[p]));
    }
    out.push_str(first.literals[steps.len()]);
    Some(out)
}

pub(super) fn compact(text: &str) -> String {
    let raw: Vec<&str> = text.split_inclusive('\n').collect();
    if raw.iter().any(|line| line.starts_with(MARKER)) {
        return text.to_owned();
    }
    let lines: Vec<Line> = raw.iter().map(|line| split(line)).collect();
    let mut output = String::with_capacity(text.len());
    let mut i = 0;
    while i < lines.len() {
        let run = lines
            .get(i + 1)
            .and_then(|next| steps(&lines[i], next))
            .filter(|s| s.iter().any(|&d| d != 0) && !has_range(raw[i]))
            .map(|s| {
                let end = (i + 2..lines.len())
                    .find(|&k| steps(&lines[k - 1], &lines[k]).as_ref() != Some(&s))
                    .unwrap_or(lines.len());
                (s, end)
            });
        if let Some((end, marker)) = run
            .filter(|(_, end)| end - i >= MIN_RUN)
            .and_then(|(s, end)| Some((end, marker(&lines[i + 1..end - 1], &s)?)))
        {
            output.push_str(raw[i]);
            output.push_str(&marker);
            output.push_str(raw[end - 1]);
            i = end;
            continue;
        }
        output.push_str(raw[i]);
        i += 1;
    }
    output
}
