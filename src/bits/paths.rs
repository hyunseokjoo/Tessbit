//! Adjacent directory runs, with no filesystem access or path normalization.
//!
//! Wire format: `@paths/2`, then ` ROOT` when every path shares a directory
//! prefix, then one line per run. A line whose first token ends in `/` is a
//! directory (below ROOT) followed by the names in it; any other line lists
//! paths below ROOT. Tokens are space-separated; a token with a space is
//! wrapped in `"`. Inside a token, `{a..b}` counts up as in bash (zero-padded
//! when an endpoint has a leading zero); a counted run keeps its first and
//! last names literal. Quotes and braces are reserved, so inputs containing
//! them pass through. The output ends with a newline only if the input did.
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

const HEADER: &str = "@paths/2";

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

/// `dir/` of a path, or `""` at the root.
pub(super) fn directory(path: &str) -> &str {
    &path[..path.rfind('/').map_or(0, |slash| slash + 1)]
}

pub(super) fn push_token(line: &mut String, token: &str) {
    if !line.is_empty() {
        line.push(' ');
    }
    if token.contains(' ') {
        line.push('"');
        line.push_str(token);
        line.push('"');
    } else {
        line.push_str(token);
    }
}

/// `shortcut_07.rs` → ("shortcut_", 7, digits, ".rs"): the last digit group.
fn counter(name: &str) -> Option<(&str, u64, &str, &str)> {
    let end = name.rfind(|c: char| c.is_ascii_digit())? + 1;
    let start = name[..end]
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |i| i + 1);
    let digits = &name[start..end];
    let value = digits.parse().ok().filter(|_| digits.len() <= 18)?;
    Some((&name[..start], value, digits, &name[end..]))
}

/// The digits bash prints for `value` in a run that started with `first`.
fn render(value: u64, first: &str) -> String {
    if first.len() > 1 && first.starts_with('0') {
        format!("{value:0width$}", width = first.len())
    } else {
        value.to_string()
    }
}

/// Names in order; five or more that count up by one in their last digit
/// group become `first prefix{a..b}suffix last`.
pub(super) fn push_names(line: &mut String, names: &[&str]) {
    let mut start = 0;
    while start < names.len() {
        let mut end = start + 1;
        if let Some((prefix, first, digits, suffix)) = counter(names[start]) {
            while end < names.len()
                && counter(names[end]).is_some_and(|(p, n, d, s)| {
                    (p, s) == (prefix, suffix)
                        && n == first + (end - start) as u64
                        && d == render(n, digits)
                })
            {
                end += 1;
            }
            if end - start >= 5 {
                let last = first + (end - start - 1) as u64;
                push_token(line, names[start]);
                let range = format!(
                    "{prefix}{{{}..{}}}{suffix}",
                    render(first + 1, digits),
                    render(last - 1, digits)
                );
                push_token(line, &range);
                push_token(line, names[end - 1]);
                start = end;
                continue;
            }
        }
        push_token(line, names[start]);
        start += 1;
    }
}

pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    if text.is_empty() || text.starts_with("@paths/") {
        return Cow::Borrowed(text.as_bytes());
    }
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let Some(paths) = lines
        .iter()
        .map(|line| path_parts(line).map(|_| line.strip_suffix('\n').unwrap_or(line)))
        .collect::<Option<Vec<_>>>()
    else {
        return Cow::Borrowed(text.as_bytes());
    };

    // The longest directory prefix every path shares.
    let mut root = directory(paths[0]);
    for path in &paths[1..] {
        let shared = root
            .char_indices()
            .zip(path.chars())
            .find(|((_, a), b)| a != b)
            .map_or(root.len().min(path.len()), |((i, _), _)| i);
        root = directory(&root[..shared]);
    }

    let mut result = String::from(HEADER);
    if !root.is_empty() {
        push_token(&mut result, root);
    }
    let paths: Vec<_> = paths.iter().map(|path| &path[root.len()..]).collect();
    let mut start = 0;
    while start < paths.len() {
        let dir = directory(paths[start]);
        let mut end = start + 1;
        while end < paths.len() && directory(paths[end]) == dir {
            end += 1;
        }
        let mut line = String::new();
        if dir.is_empty() || end - start > 1 {
            if !dir.is_empty() {
                push_token(&mut line, dir);
            }
            let names: Vec<_> = paths[start..end].iter().map(|p| &p[dir.len()..]).collect();
            push_names(&mut line, &names);
        } else {
            push_token(&mut line, paths[start]);
        }
        result.push('\n');
        result.push_str(&line);
        start = end;
    }
    if text.ends_with('\n') {
        result.push('\n');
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
            "@paths/2\na/b\n",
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
        assert_eq!(
            std::str::from_utf8(&output).unwrap(),
            "@paths/2 packages/editor/src/preferences/panels/\n\
             shortcut_00.rs shortcut_{01..38}.rs shortcut_39.rs\n"
        );
    }

    #[test]
    fn paths_counter_runs_follow_bash_padding() {
        let names = |list: &[&str]| {
            let mut line = String::new();
            push_names(&mut line, list);
            line
        };
        assert_eq!(names(&["a8", "a9", "a10", "a11", "a12"]), "a8 a{9..11} a12");
        assert_eq!(
            names(&["v098", "v099", "v100", "v101", "v102"]),
            "v098 v{099..101} v102"
        );
        // A width change or a gap ends the run.
        assert_eq!(
            names(&["a8", "a9", "a010", "a11", "a12"]),
            "a8 a9 a010 a11 a12"
        );
        assert_eq!(names(&["a1", "a2", "a3", "a5", "a6"]), "a1 a2 a3 a5 a6");
        assert_eq!(names(&["x 1", "x 2"]), "\"x 1\" \"x 2\"");
    }
}
