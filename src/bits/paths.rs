//! Adjacent directory runs, with no filesystem access or path normalization.
//!
//! Wire format: `@paths/1\n`, followed by literal path lines or blocks containing
//! `directory/{\n`, one basename per line, and `}`. Braces are reserved, so inputs
//! containing either brace pass through. A block's closing line has the same
//! ending as its last source path; this preserves an absent final newline.
//! Only LF-delimited, unquoted path lists are recognized. CRLF, control bytes,
//! shell/listing punctuation, blank lines, directory entries, and mixed text
//! pass through. All validation and token counting happen before returning data.

use std::borrow::Cow;
use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct PathsBit;

impl super::Bit for PathsBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input) {
            Ok(text) => output.write_all(&compact(text)),
            Err(_) => output.write_all(input),
        }
    }
}

const HEADER: &str = "@paths/1\n";

fn path_parts(line: &str) -> Option<(&str, &str)> {
    let body = line.strip_suffix('\n').unwrap_or(line);
    if body.is_empty()
        || body.chars().any(|c| {
            c.is_control() || matches!(c, '{' | '}' | '\\' | '"' | '\'' | ':' | '|' | '<' | '>')
        })
        || body.starts_with(char::is_whitespace)
        || body.contains("//")
    {
        return None;
    }
    // A long listing can still contain a slash in its filename column.
    let first = body.split_whitespace().next()?;
    if first.len() >= 10
        && matches!(
            first.as_bytes()[0],
            b'-' | b'd' | b'l' | b'c' | b'b' | b'p' | b's'
        )
        && first.as_bytes()[1..10]
            .iter()
            .all(|b| b"rwxstST-".contains(b))
    {
        return None;
    }
    // Root files (`Cargo.toml`) and `find` entries (`.`, `src`) have no
    // directory; they stay literal lines and never start a block.
    let Some(slash) = body.rfind('/') else {
        return Some(("", body));
    };
    let (directory, name) = body.split_at(slash + 1);
    if name.is_empty() || matches!(name, "." | "..") {
        return None;
    }
    Some((directory, name))
}

pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    if text.is_empty() || text.starts_with(HEADER) {
        return Cow::Borrowed(text.as_bytes());
    }
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let Some(paths) = lines
        .iter()
        .map(|line| path_parts(line))
        .collect::<Option<Vec<_>>>()
    else {
        return Cow::Borrowed(text.as_bytes());
    };

    let mut result = String::from(HEADER);
    let mut start = 0;
    while start < paths.len() {
        let directory = paths[start].0;
        let mut end = start + 1;
        while end < paths.len() && paths[end].0 == directory {
            end += 1;
        }
        if end - start == 1 || directory.is_empty() {
            lines[start..end]
                .iter()
                .for_each(|line| result.push_str(line));
        } else {
            result.push_str(directory);
            result.push_str("{\n");
            for (_, name) in &paths[start..end] {
                result.push_str(name);
                result.push('\n');
            }
            result.push('}');
            if lines[end - 1].ends_with('\n') {
                result.push('\n');
            }
        }
        start = end;
    }

    if result.len() < text.len()
        && matches!(
            (crate::count_tokens(text), crate::count_tokens(&result)),
            (Ok(before), Ok(after)) if after < before
        )
    {
        Cow::Owned(result.into_bytes())
    } else {
        Cow::Borrowed(text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_unsafe_and_unprofitable_inputs_are_borrowed() {
        for text in [
            "",
            "a/b\na/c\n",
            "a\0b\0",
            "a/b\r\na/c\r\n",
            "\u{1b}[31ma/b\n",
            "a/b\nplain text\n",
            "a/b\n\na/c\n",
            "a/{b\na/c\n",
            "a/b/\na/c/\n",
            "a/b:1:message\na/c:2:message\n",
            "@paths/1\na/b\n",
            "-rw-r--r-- 1 user group 12 Dec 18 dir/a\n-rw-r--r-- 1 user group 12 Dec 18 dir/b\n",
        ] {
            assert!(matches!(compact(text), Cow::Borrowed(_)), "{text:?}");
        }
    }

    #[test]
    fn paths_directory_is_not_repeated_in_a_run() {
        let parent = "packages/editor/src/preferences/panels/";
        let input = (0..40)
            .map(|n| format!("{parent}shortcut_{n:02}.rs\n"))
            .collect::<String>();
        let output = compact(&input);
        assert!(matches!(output, Cow::Owned(_)));
        let output = std::str::from_utf8(&output).unwrap();
        assert_eq!(output.matches(parent).count(), 1);
        assert_eq!(output.lines().count(), 43);
        assert!(
            output.starts_with(
                "@paths/1\npackages/editor/src/preferences/panels/{\nshortcut_00.rs\n"
            )
        );
        assert!(output.ends_with("shortcut_39.rs\n}\n"));
    }
}
