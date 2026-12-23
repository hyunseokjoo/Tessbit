use super::blocks::Run;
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

const LITERAL: [&str; 3] = ["HEAD detached ", "No commits yet", "nothing to commit"];

const SECTIONS: [&str; 3] = [
    "Changes to be committed:",
    "Changes not staged for commit:",
    "Untracked files:",
];

const DROPPED: [&str; 2] = [
    "no changes added to commit",
    "nothing added to commit but untracked files present",
];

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

pub(super) fn leading(lines: &[&str]) -> Run {
    const INSIDE: [&str; 5] = [
        "\t",
        "  (use \"git ",
        "Your branch ",
        "and have ",
        "No commits yet",
    ];
    let mut len = usize::from(lines[0].starts_with("On branch "));
    for (at, line) in lines.iter().enumerate().skip(1) {
        let body = line.trim_end_matches('\n');
        let starts = |text: &&str| body.starts_with(text);
        let last = starts(&"nothing to commit") || DROPPED.iter().any(starts);
        if len == 0
            || !(last || body.is_empty() || SECTIONS.contains(&body) || INSIDE.iter().any(starts))
        {
            break;
        }
        if !body.is_empty() {
            len = at + 1;
        }
        if last {
            break;
        }
    }
    Run { len, whole: true }
}

pub(super) fn short_entry(line: &str) -> bool {
    matches!(line.as_bytes(), [a, b, b' ', ..] if [a, b].iter().all(|c| b" MADRCTU?!#".contains(c)))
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
