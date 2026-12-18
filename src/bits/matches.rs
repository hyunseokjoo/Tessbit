//! Lossless adjacent-path factoring for plain `path:line:body` search results.
//!
//! Each run is a path header followed by the original `line:body` fragments.
//! Headers end in LF; record endings (including a missing final newline) are
//! borrowed unchanged. Colon-bearing paths and multiple possible line-number
//! separators are ambiguous, so the entire input passes through in those cases.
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
    let body = body
        .strip_suffix("\r\n")
        .or_else(|| body.strip_suffix('\n'))
        .unwrap_or(body);
    if body.chars().any(|ch| ch.is_control() && ch != '\t') {
        return None;
    }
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

/// Matches the existing JSON Bit's borrowed-or-owned byte interface.
/// Invalid, ambiguous, unmeasurable, and non-saving inputs retain every byte.
pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    let original = || Cow::Borrowed(text.as_bytes());
    let mut previous = None;
    let mut output = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let Some((path, rest)) = record(line) else {
            return original();
        };
        if previous != Some(path) {
            output.push_str(path);
            output.push('\n');
            previous = Some(path);
        }
        output.push_str(rest);
    }
    if output.len() >= text.len() || crate::tokens::check_token_spans(text, &output).is_err() {
        return original();
    }
    match (crate::count_tokens(text), crate::count_tokens(&output)) {
        (Ok(before), Ok(after)) if after < before => Cow::Owned(output.into_bytes()),
        _ => original(),
    }
}
