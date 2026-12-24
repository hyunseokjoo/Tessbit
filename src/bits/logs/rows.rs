use super::{diff_line, excluded, split_line, write_runs};
use std::io;

const MIN_ROWS: usize = 4;
const MAX_COLUMNS: usize = 4;

struct Row<'a> {
    literals: Vec<&'a str>,
    numbers: Vec<&'a str>,
    ending: &'a str,
}

impl<'a> Row<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        if !line.contains(|c: char| c.is_ascii_digit()) || line.contains(['{', '}']) || listed(line)
        {
            return None;
        }
        let (mut rest, ending) = split_line(line);
        let (mut literals, mut numbers) = (Vec::new(), Vec::new());
        while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
            let end = start + number_len(&rest[start..]);
            literals.push(&rest[..start]);
            numbers.push(&rest[start..end]);
            rest = &rest[end..];
        }
        literals.push(rest);
        Some(Self {
            literals,
            numbers,
            ending,
        })
    }

    fn continues(&self, first: &Self) -> bool {
        self.literals == first.literals && (self.ending.is_empty() || self.ending == first.ending)
    }
}

fn number_len(text: &str) -> usize {
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let whole = digits(text);
    match text[whole..].strip_prefix('.').map(digits) {
        Some(fraction) if fraction > 0 => whole + 1 + fraction,
        _ => whole,
    }
}

fn listed(line: &str) -> bool {
    let body = split_line(line).0;
    let permissions = body.len() > 10
        && body.starts_with(['-', 'd', 'l', 'b', 'c', 'p', 's'])
        && body
            .bytes()
            .skip(1)
            .take(9)
            .all(|b| b"rwxsStT-".contains(&b));
    let file_name = !body.contains(char::is_whitespace)
        && body
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.starts_with(|c: char| c.is_ascii_alphabetic()));
    permissions || file_name || body.starts_with("< ") || body.starts_with("> ")
}

pub(super) fn is_template(line: &str) -> bool {
    let Some((body, count)) = split_line(line).0.rsplit_once("  x") else {
        return false;
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits(count)
        && body.split('{').skip(1).any(|rest| {
            rest.split_once('}').is_some_and(|(hole, _)| {
                hole.is_empty()
                    || hole
                        .split_once("..")
                        .is_some_and(|(first, last)| digits(first) && digits(last))
            })
        })
}

enum Column {
    Same,
    Counting,
    Varying,
}

fn column(rows: &[&Row], at: usize) -> Column {
    let mut pairs = rows
        .windows(2)
        .map(|pair| (pair[0].numbers[at], pair[1].numbers[at]));
    if pairs.clone().all(|(a, b)| a == b) {
        return Column::Same;
    }
    let value = |text: &str| -> Option<u64> {
        let value: u64 = text.parse().ok()?;
        (text == "0" || !text.starts_with('0')).then_some(value)
    };
    let counting = pairs.all(|(a, b)| {
        value(a)
            .zip(value(b))
            .is_some_and(|(a, b)| a.checked_add(1) == Some(b))
    });
    if counting {
        Column::Counting
    } else {
        Column::Varying
    }
}

fn encode(rows: &[&Row]) -> Option<(usize, String)> {
    if rows.len() < MIN_ROWS {
        return None;
    }
    let (first, last) = (rows[0], rows[rows.len() - 1]);
    let mut out = String::new();
    let mut varying = Vec::new();
    for (at, number) in first.numbers.iter().enumerate() {
        out.push_str(first.literals[at]);
        match column(rows, at) {
            Column::Same => out.push_str(number),
            Column::Counting => out.push_str(&format!("{{{number}..{}}}", last.numbers[at])),
            Column::Varying => {
                varying.push(at);
                out.push_str("{}");
            }
        }
    }
    if varying.len() > MAX_COLUMNS || !out.contains('{') {
        return None;
    }
    if varying.is_empty() && last.ending.is_empty() {
        return encode(&rows[..rows.len() - 1]);
    }
    out.push_str(first.literals[first.numbers.len()]);
    out.push_str(&format!("  x{}{}", rows.len(), first.ending));
    if !varying.is_empty() {
        for row in rows {
            let values: Vec<&str> = varying.iter().map(|&at| row.numbers[at]).collect();
            out.push_str(&values.join(" "));
            out.push_str(row.ending);
        }
    }
    Some((rows.len(), out))
}

pub(super) fn fold(text: &str) -> io::Result<Option<Vec<u8>>> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if lines.iter().any(|line| is_template(line)) {
        return Ok(None);
    }
    let mut hunk = false;
    let rows: Vec<Option<Row>> = lines
        .iter()
        .zip(excluded(&lines))
        .map(|(line, excluded)| {
            hunk = line.starts_with("@@ -") || hunk && diff_line(split_line(line).0);
            (!excluded && !hunk).then(|| Row::parse(line)).flatten()
        })
        .collect();
    let mut out = Vec::new();
    let (mut copied, mut at) = (0, 0);
    for run in rows.chunk_by(|a, b| matches!((a, b), (Some(a), Some(b)) if b.continues(a))) {
        let start = at;
        at += run.len();
        let run: Vec<&Row> = run.iter().flatten().collect();
        let Some((count, encoded)) = encode(&run) else {
            continue;
        };
        let end = start + count;
        if encoded.len() < write_runs(&lines[start..end].concat(), &mut io::sink())? {
            write_runs(&lines[copied..start].concat(), &mut out)?;
            out.extend_from_slice(encoded.as_bytes());
            copied = end;
        }
    }
    if out.is_empty() {
        return Ok(None);
    }
    write_runs(&lines[copied..].concat(), &mut out)?;
    Ok(Some(out))
}
