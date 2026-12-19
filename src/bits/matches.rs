//! Lossless adjacent-path factoring for grep/rg results.
//!
//! Each run of one path becomes a path header followed by the original line
//! remainders: `N:body` for matches, `N-body` for `-A/-B/-C` context lines of a
//! path that also has a match line, and `:body` when no line carries a number.
//! `--` group separators stay as they are. Headers end in LF; record endings
//! (including a missing final newline) are borrowed unchanged. Colon-bearing
//! paths, headers that could read as a record, and lines with more than one
//! plausible split are ambiguous, so the entire input passes through.
//!
//! Within a path, three or more records with the same separator whose line
//! numbers count up by one become a range header, `21-38:` (or `21-38-` for
//! context), followed by exactly that many raw bodies. If any remainder
//! already reads as such a header, the entire input passes through.

use std::borrow::Cow;
use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct MatchesBit;

impl super::Bit for MatchesBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input) {
            Ok(text) => output.write_all(&compact(text)),
            Err(_) => output.write_all(input),
        }
    }
}

fn record(line: &str) -> Option<(&str, &str)> {
    let (path, rest) = line.split_once(':')?;
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    let (number, body) = rest.split_once(':')?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if !plain(body) {
        return None;
    }
    let body = body
        .strip_suffix("\r\n")
        .or_else(|| body.strip_suffix('\n'))
        .unwrap_or(body);
    // `path:line:column:body` and colon-bearing paths have another plausible
    // separator. Body colons without a numeric field remain ordinary text.
    let mut fields = body.split(':');
    while let Some(field) = fields.next() {
        if !field.is_empty()
            && field.bytes().all(|byte| byte.is_ascii_digit())
            && fields.clone().next().is_some()
        {
            return None;
        }
    }
    Some((path, rest))
}

/// Text without control characters other than tab, ignoring the line ending.
fn plain(line: &str) -> bool {
    let body = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);
    !body.chars().any(|ch| ch.is_control() && ch != '\t')
}

/// `path-N-body`, for exactly one path that also has a match line.
fn context<'a>(line: &'a str, paths: &[&'a str]) -> Option<(&'a str, &'a str)> {
    let mut found = paths.iter().filter_map(|&path| {
        let rest = line.strip_prefix(path)?.strip_prefix('-')?;
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0 && rest[digits..].starts_with('-')).then_some((path, rest))
    });
    let first = found.next()?;
    (found.next().is_none() && plain(first.1)).then_some(first)
}

/// `path:body` from output without line numbers; the remainder keeps its colon.
fn unnumbered(line: &str) -> Option<(&str, &str)> {
    let (path, _) = line.split_once(':')?;
    if path.is_empty()
        || !path.contains(['/', '.'])
        || path.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        || !plain(line)
    {
        return None;
    }
    Some((path, &line[path.len()..]))
}

fn separator(line: &str) -> bool {
    matches!(line, "--" | "--\n" | "--\r\n")
}

/// `21:body` → (21, ':', "body…"), keeping the body's line ending.
fn numbered(rest: &str) -> Option<(u64, char, &str)> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let sep = rest[digits..]
        .chars()
        .next()
        .filter(|c| matches!(c, ':' | '-'))?;
    Some((rest[..digits].parse().ok()?, sep, &rest[digits + 1..]))
}

/// `21-38:` or `21-38-`, ignoring the line ending: a range header.
fn header_shaped(rest: &str) -> bool {
    match numbered(rest.trim_end_matches(['\n', '\r'])) {
        Some((_, '-', tail)) => numbered(tail).is_some_and(|(_, _, end)| end.is_empty()),
        _ => false,
    }
}

/// Writes one path's remainders, folding counted runs.
fn flush(output: &mut String, rests: &mut Vec<&str>) {
    let mut i = 0;
    while i < rests.len() {
        let run = match numbered(rests[i]) {
            // Stops at u64::MAX instead of wrapping, so the header's end is
            // always one of the numbers seen.
            Some((first, sep, _)) => rests[i..]
                .iter()
                .zip(std::iter::successors(Some(first), |n| n.checked_add(1)))
                // Exact digits: `007` is not 7 and keeps its own record.
                .take_while(|(rest, n)| rest.starts_with(&format!("{n}{sep}")))
                .count(),
            None => 1,
        };
        if run >= 3 {
            let (first, sep, _) = numbered(rests[i]).unwrap();
            let last = first + (run as u64 - 1);
            output.push_str(&format!("{first}-{last}{sep}\n"));
            for rest in &rests[i..i + run] {
                output.push_str(numbered(rest).unwrap().2);
            }
            i += run;
        } else {
            output.push_str(rests[i]);
            i += 1;
        }
    }
    rests.clear();
}

fn factor(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let records: Vec<_> = lines.iter().map(|line| record(line)).collect();
    let mut paths: Vec<&str> = records.iter().flatten().map(|&(path, _)| path).collect();
    paths.sort_unstable();
    paths.dedup();
    let numbered = !paths.is_empty();
    let mut previous = None;
    let mut groups: Vec<Result<(&str, &str), &str>> = Vec::with_capacity(lines.len());
    for (&line, record) in lines.iter().zip(records) {
        let (path, rest) = match record {
            // A match line that also reads as another path's context line.
            Some(_) if context(line, &paths).is_some() => return None,
            Some(found) => found,
            None if numbered && separator(line) => {
                groups.push(Err(line));
                continue;
            }
            None if numbered => context(line, &paths)?,
            None => unnumbered(line)?,
        };
        // A header must not read as a separator or an `N-` context record.
        let digits = path.bytes().take_while(u8::is_ascii_digit).count();
        if path == "--" || (digits > 0 && path[digits..].starts_with('-')) {
            return None;
        }
        groups.push(Ok((path, rest)));
    }

    // A remainder that reads as a range header would decode as one.
    if groups.iter().flatten().any(|(_, rest)| header_shaped(rest)) {
        return None;
    }
    let mut output = String::with_capacity(text.len());
    let mut rests = Vec::new();
    for item in groups {
        match item {
            Err(separator) => {
                flush(&mut output, &mut rests);
                output.push_str(separator);
            }
            Ok((path, rest)) => {
                if previous != Some(path) {
                    flush(&mut output, &mut rests);
                    output.push_str(path);
                    output.push('\n');
                    previous = Some(path);
                }
                rests.push(rest);
            }
        }
    }
    flush(&mut output, &mut rests);
    Some(output)
}

/// Matches the existing JSON Bit's borrowed-or-owned byte interface.
/// Invalid, ambiguous, unmeasurable, and non-saving inputs retain every byte.
pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    let original = || Cow::Borrowed(text.as_bytes());
    let Some(output) = factor(text) else {
        return original();
    };
    if output.len() >= text.len() || crate::tokens::check_token_spans(text, &output).is_err() {
        return original();
    }
    match (crate::count_tokens(text), crate::count_tokens(&output)) {
        (Ok(before), Ok(after)) if after < before => Cow::Owned(output.into_bytes()),
        _ => original(),
    }
}
