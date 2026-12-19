//! Lossless adjacent-path factoring for grep/rg results.
//!
//! Each run of one path becomes a path header followed by the original line
//! remainders: `N:body` for matches, `N-body` for `-A/-B/-C` context lines of a
//! path that also has a match line, and `:body` when no line carries a number.
//! `--` group separators stay as they are. Headers end in LF; record endings
//! (including a missing final newline) are borrowed unchanged. Colon-bearing
//! paths, headers that could read as a record, and lines with more than one
//! plausible split are ambiguous, so the entire input passes through.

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

fn factor(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let records: Vec<_> = lines.iter().map(|line| record(line)).collect();
    let mut paths: Vec<&str> = records.iter().flatten().map(|&(path, _)| path).collect();
    paths.sort_unstable();
    paths.dedup();
    let numbered = !paths.is_empty();
    let mut previous = None;
    let mut output = String::with_capacity(text.len());
    for (&line, record) in lines.iter().zip(records) {
        let (path, rest) = match record {
            // A match line that also reads as another path's context line.
            Some(_) if context(line, &paths).is_some() => return None,
            Some(found) => found,
            None if numbered && separator(line) => {
                output.push_str(line);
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
        if previous != Some(path) {
            output.push_str(path);
            output.push('\n');
            previous = Some(path);
        }
        output.push_str(rest);
    }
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
