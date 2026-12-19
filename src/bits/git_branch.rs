//! `git branch -a` with each remote-tracking line whose branch also exists
//! locally folded into a marker on the local line: `  feat/x [origin]` stands
//! for `  feat/x` plus `  remotes/origin/feat/x`. Remote-only branches, the
//! `remotes/<r>/HEAD -> …` line, the current (`*`) and worktree (`+`) marks and
//! a detached-HEAD line stay as they are.
//!
//! A branch-shaped line is `* `, `+ ` or two spaces followed by a name, a
//! marked name, `remotes/<r>/<name>`, or `remotes/<r>/HEAD -> <target>`, or
//! a `* (…)` detached-HEAD line. A name is non-empty and holds no ASCII space,
//! tab, `[` or `]`; any other character, Unicode whitespace included, is part
//! of it. A block is a run of adjacent branch-shaped lines, so `git branch -a` inside
//! a compound command's output folds in place. To restore a folded block,
//! write its non-remote lines without markers, then its remote lines plus one
//! `  remotes/<r>/<name>` per marker, sorted by name (git's default order).
//! Every folded block is checked to restore byte for byte and is left as it
//! was otherwise. `[` cannot appear in a ref name, so a marker is unambiguous;
//! input that already holds a marker-shaped line, CR or ANSI passes through.
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

#[derive(Debug, Default, Clone, Copy)]
pub struct GitBranchBit;

impl super::Bit for GitBranchBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input).ok().and_then(compact) {
            Some(text) => output.write_all(text.as_bytes()),
            None => output.write_all(input),
        }
    }
}

enum Line<'a> {
    /// `* name`, `+ name` or `  name`.
    Local(&'a str),
    /// A local line carrying the remotes folded into it.
    Marked(&'a str, Vec<&'a str>),
    /// `remotes/<remote>/<name>` or `remotes/<remote>/HEAD -> <target>`.
    Remote(&'a str),
    /// `* (HEAD detached at …)`.
    Detached,
}

fn word(text: &str) -> bool {
    !text.is_empty() && !text.contains([' ', '\t', '[', ']'])
}

fn classify(line: &str) -> Option<Line<'_>> {
    if let Some(rest) = line.strip_prefix("  remotes/") {
        let name = rest.split_once(" -> ").map_or(
            rest,
            |(name, target)| {
                if word(target) { name } else { "" }
            },
        );
        return word(name).then_some(Line::Remote(rest));
    }
    if line.starts_with("* (") && line.ends_with(')') {
        return Some(Line::Detached);
    }
    let rest = ["* ", "+ ", "  "]
        .iter()
        .find_map(|mark| line.strip_prefix(mark))?;
    if word(rest) {
        return Some(Line::Local(rest));
    }
    let (name, remotes) = rest.strip_suffix(']')?.split_once(" [")?;
    let remotes: Vec<&str> = remotes.split(' ').collect();
    (word(name) && remotes.iter().all(|r| word(r))).then_some(Line::Marked(name, remotes))
}

/// The sort key of a remote line: its name, without a symref target.
fn key(remote: &str) -> &str {
    remote.split_once(" -> ").map_or(remote, |(name, _)| name)
}

/// Restore one block; blocks without a marker are literal.
fn unfold(block: &[&str]) -> Vec<String> {
    let lines: Vec<Line> = block.iter().filter_map(|l| classify(l)).collect();
    if !lines.iter().any(|l| matches!(l, Line::Marked(..))) {
        return block.iter().map(|l| l.to_string()).collect();
    }
    let mut out = Vec::new();
    let mut remotes = Vec::new();
    for (line, parsed) in block.iter().zip(&lines) {
        match parsed {
            Line::Remote(remote) => remotes.push(remote.to_string()),
            Line::Marked(name, marks) => {
                out.push(line[..line.len() - marks.join(" ").len() - 3].to_string());
                remotes.extend(marks.iter().map(|r| format!("{r}/{name}")));
            }
            _ => out.push(line.to_string()),
        }
    }
    remotes.sort_by(|a, b| key(a).cmp(key(b)));
    out.extend(remotes.into_iter().map(|r| format!("  remotes/{r}")));
    out
}

/// Fold one block of branch-shaped lines, or `None` when nothing folds or
/// the result would not restore exactly.
fn fold(block: &[&str]) -> Option<Vec<String>> {
    let mut locals = BTreeMap::new();
    for line in block {
        if let Some(Line::Local(name)) = classify(line)
            && locals.insert(name, Vec::new()).is_some()
        {
            return None;
        }
    }
    let mut kept = Vec::new();
    for line in block {
        if let Some(Line::Remote(remote)) = classify(line)
            && !remote.contains(" -> ")
            && let Some((origin, name)) = remote.split_once('/')
            && let Some(marks) = locals.get_mut(name)
        {
            marks.push(origin);
            continue;
        }
        kept.push(*line);
    }
    if kept.len() == block.len() {
        return None;
    }
    let folded: Vec<String> = kept
        .iter()
        .map(|line| match classify(line) {
            Some(Line::Local(name)) if !locals[name].is_empty() => {
                format!("{line} [{}]", locals[name].join(" "))
            }
            _ => line.to_string(),
        })
        .collect();
    let refs: Vec<&str> = folded.iter().map(String::as_str).collect();
    (unfold(&refs) == block).then_some(folded)
}

fn compact(text: &str) -> Option<String> {
    if text.contains(['\r', '\x1b']) {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    if lines
        .iter()
        .any(|l| matches!(classify(l), Some(Line::Marked(..))))
    {
        return None;
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut folded = false;
    let mut i = 0;
    while i < lines.len() {
        let start = i;
        while i < lines.len() && classify(lines[i]).is_some() {
            i += 1;
        }
        if i == start {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        match fold(&lines[start..i]) {
            Some(block) => {
                folded = true;
                out.extend(block);
            }
            None => out.extend(lines[start..i].iter().map(|l| l.to_string())),
        }
    }
    folded.then(|| out.join("\n"))
}
