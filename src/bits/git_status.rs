//! Default (long, English) `git status` printed the way `git status -sb` does.
//!
//! `On branch X` and its tracking sentence become `## X...origin/X [ahead 1]`.
//! Each entry becomes `XY path`: a staged change fills X, an unstaged change
//! fills Y, and untracked files are `??`. A file changed in both areas keeps
//! two lines. Adjacent entries with the same code in one directory share a
//! line, `XY dir/ name name`, as in `filter --mode paths` (a path or name
//! with a space is quoted, counted runs become `first p{a..b}s last`). The
//! fixed `(use "git ...")` hints, blank lines and the `no changes added` /
//! `nothing added` footers are dropped. Conflicts, renames, copies, short or
//! `-z` formats, `--column` layout, submodule `(new commits)` suffixes, other
//! locales, quotes or braces in paths, and any unknown line pass through.

use super::paths::{directory, push_names, push_token};
use std::io::{self, Write};
use std::iter::Peekable;
use std::str::Lines;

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

const STATUSES: [(&str, char); 4] = [
    ("new file:   ", 'A'),
    ("modified:   ", 'M'),
    ("deleted:    ", 'D'),
    ("typechange: ", 'T'),
];

/// Lines kept as they are.
const LITERAL: [&str; 3] = ["HEAD detached ", "No commits yet", "nothing to commit"];

/// Footers that only repeat what the entries already show.
const DROPPED: [&str; 2] = [
    "no changes added to commit",
    "nothing added to commit but untracked files present",
];

/// `## X...U [ahead 1, behind 2]` from the branch line and its tracking text.
fn branch(name: &str, lines: &mut Peekable<Lines>) -> Option<String> {
    let mut header = format!("## {name}");
    let Some(tracking) = lines.next_if(|line| line.starts_with("Your branch ")) else {
        return Some(header);
    };
    let (_, upstream) = tracking.split_once('\'')?;
    let (upstream, rest) = upstream.split_once('\'')?;
    let count = || -> Option<u64> { rest.strip_prefix(" by ")?.split(' ').next()?.parse().ok() };
    let state = if tracking.starts_with("Your branch is up to date with '") && rest == "." {
        String::new()
    } else if tracking.starts_with("Your branch is ahead of '") {
        format!(" [ahead {}]", count()?)
    } else if tracking.starts_with("Your branch is behind '") {
        format!(" [behind {}]", count()?)
    } else if tracking.starts_with("Your branch is based on '")
        && rest == ", but the upstream is gone."
    {
        " [gone]".to_owned()
    } else if tracking.starts_with("Your branch and '") && rest == " have diverged," {
        let counts = lines.next()?.strip_prefix("and have ")?;
        let (ahead, behind) = counts.split_once(" and ")?;
        let behind = behind.strip_suffix(" different commits each, respectively.")?;
        let (ahead, behind) = (ahead.parse::<u64>().ok()?, behind.parse::<u64>().ok()?);
        format!(" [ahead {ahead}, behind {behind}]")
    } else {
        return None;
    };
    header.push_str("...");
    header.push_str(upstream);
    header.push_str(&state);
    Some(header)
}

/// `(XY, path)` for one entry line; `section` is `_ `, ` _` or `??`.
fn entry<'a>(line: &'a str, section: &str) -> Option<(String, &'a str)> {
    let rest = line.strip_prefix('\t')?;
    let (code, path) = if section == "??" {
        ("??".to_owned(), rest)
    } else {
        let (word, letter) = STATUSES.iter().find(|(word, _)| rest.starts_with(word))?;
        (
            section.replace('_', &letter.to_string()),
            &rest[word.len()..],
        )
    };
    // A submodule's `sm (new commits)` suffix looks like part of the path, and
    // `--column` layout puts several untracked names on one line, sometimes
    // one space apart.
    if path.is_empty()
        || path.starts_with(' ')
        || path.ends_with(')')
        || (section == "??" && path.contains(' '))
        || path.contains(['{', '}', '"', '\t'])
    {
        return None;
    }
    Some((code, path))
}

fn compact(text: &str) -> Option<String> {
    if !text.ends_with('\n') || text.contains('\r') {
        return None;
    }
    let mut out = Vec::new();
    let mut entries = Vec::new();
    let mut section = None;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(name) = line.strip_prefix("On branch ") {
            out.push(branch(name, &mut lines)?);
            continue;
        }
        if line.starts_with('\t') {
            entries.push(entry(line, section?)?);
            continue;
        }
        flush(&mut out, &mut entries);
        match line {
            "Changes to be committed:" => section = Some("_ "),
            "Changes not staged for commit:" => section = Some(" _"),
            "Untracked files:" => section = Some("??"),
            "" => section = None,
            _ if line.starts_with("  (use \"git ") && line.ends_with(')') => {}
            _ if DROPPED.iter().any(|prefix| line.starts_with(prefix)) => {}
            _ if LITERAL.iter().any(|prefix| line.starts_with(prefix)) => out.push(line.to_owned()),
            _ => return None,
        }
    }
    flush(&mut out, &mut entries);
    Some(out.join("\n") + "\n")
}

/// One line per run of adjacent entries with the same code and directory.
fn flush(out: &mut Vec<String>, entries: &mut Vec<(String, &str)>) {
    let mut start = 0;
    while start < entries.len() {
        let (code, path) = &entries[start];
        let dir = directory(path);
        let same =
            |(c, p): &(String, &str)| c == code && directory(p) == dir && p.len() > dir.len();
        let end = if dir.is_empty() || !same(&entries[start]) {
            start + 1
        } else {
            start + entries[start..].iter().take_while(|e| same(e)).count()
        };
        let mut line = code.clone();
        if end - start >= 2 {
            push_token(&mut line, dir);
            let names: Vec<_> = entries[start..end]
                .iter()
                .map(|(_, p)| &p[dir.len()..])
                .collect();
            push_names(&mut line, &names);
        } else {
            push_token(&mut line, path);
        }
        out.push(line);
        start = end;
    }
    entries.clear();
}
