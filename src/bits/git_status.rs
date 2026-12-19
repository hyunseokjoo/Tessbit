//! Default (long, English) `git status` with repeated directories folded.
//!
//! Consecutive entries of one section with the same status and directory
//! become `\t<status>dir/{`, one basename per line, and `}`, as in
//! `filter --mode paths`. Branch lines, section headers, hints and footers
//! stay as they are. Conflicts, renames, copies, short or `-z` formats, other
//! locales, braces or quotes in paths and any unknown line pass through.

use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct GitStatusBit;

impl super::Bit for GitStatusBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input).ok().and_then(compact) {
            Some(text) => output.write_all(text.as_bytes()),
            None => output.write_all(input),
        }
    }
}

const STATUSES: [&str; 4] = [
    "new file:   ",
    "modified:   ",
    "deleted:    ",
    "typechange: ",
];

/// Branch, tracking, hint and footer lines that need no change.
fn known(line: &str) -> bool {
    [
        "On branch ",
        "HEAD detached ",
        "Your branch ",
        "and have ",
        "no changes added to commit",
        "nothing to commit",
        "nothing added to commit but untracked files present",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
        || (line.starts_with("  (") && line.ends_with(')'))
}

/// `(tab and status, directory, basename)`; the directory is empty for
/// root files and untracked directories, which never fold.
fn entry(line: &str, untracked: bool) -> Option<(&str, &str, &str)> {
    let rest = line.strip_prefix('\t')?;
    let status = if untracked {
        0
    } else {
        STATUSES.iter().find(|s| rest.starts_with(*s))?.len()
    };
    let path = &rest[status..];
    if path.is_empty() || path.starts_with(' ') || path.contains(['{', '}', '"', '\t']) {
        return None;
    }
    let (directory, name) = match path.rfind('/') {
        Some(slash) if slash + 1 < path.len() => path.split_at(slash + 1),
        _ => ("", path),
    };
    Some((&line[..1 + status], directory, name))
}

fn compact(text: &str) -> Option<String> {
    if !text.ends_with('\n') || text.contains('\r') {
        return None;
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::with_capacity(text.len());
    // Some(untracked) inside a section's entries.
    let mut section = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(untracked) = section
            && line.starts_with('\t')
        {
            let (prefix, directory, _) = entry(line, untracked)?;
            let same = |next: &str| {
                entry(next, untracked).is_some_and(|(p, d, _)| p == prefix && d == directory)
            };
            let end = if directory.is_empty() {
                i + 1
            } else {
                i + 1 + lines[i + 1..].iter().take_while(|next| same(next)).count()
            };
            if end - i >= 2 {
                out.push_str(prefix);
                out.push_str(directory);
                out.push_str("{\n");
                for next in &lines[i..end] {
                    out.push_str(entry(next, untracked)?.2);
                    out.push('\n');
                }
                out.push_str("}\n");
            } else {
                out.push_str(line);
                out.push('\n');
            }
            i = end;
            continue;
        }
        section = match line {
            "Changes to be committed:" | "Changes not staged for commit:" => Some(false),
            "Untracked files:" => Some(true),
            "" => None,
            _ if known(line) => section,
            _ => return None,
        };
        out.push_str(line);
        out.push('\n');
        i += 1;
    }
    Some(out)
}
