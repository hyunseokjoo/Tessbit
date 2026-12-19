//! POSIX `ls -l` with each run of entries that share permissions, link count,
//! owner and group printing that prefix once on its own line. The entries
//! follow as their unchanged remainders, which start with the original
//! spaces before the size, so `prefix + remainder` restores every line.
//!
//! Other lines (`total N`, headers, or the rest of a compound command's
//! output) stay as they are. A remainder run ends at the first line that does
//! not start with a space, so a run is left unfolded when the line after it
//! starts with one. A bare `permissions links owner group` line in the input
//! would read as a prefix, so it passes the whole input through, as do ANSI
//! and CRLF input.
use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct LsLongBit;

impl super::Bit for LsLongBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input).ok().and_then(compact) {
            Some(text) => output.write_all(text.as_bytes()),
            None => output.write_all(input),
        }
    }
}

/// `(permissions .. group, remainder)` for one long-format entry.
fn entry(line: &str) -> Option<(&str, &str)> {
    let perms = line.as_bytes().get(..10)?;
    if !b"-dlcbps".contains(&perms[0]) || !perms[1..].iter().all(|b| b"rwxsStT-".contains(b)) {
        return None;
    }
    // Four whitespace-separated fields: permissions, links, owner, group.
    let mut end = 0;
    for field in 0..4 {
        let rest = &line[end..];
        let start = end + (rest.len() - rest.trim_start_matches(' ').len());
        if field > 0 && start == end {
            return None;
        }
        let len = line[start..].find(' ')?;
        if field == 1 && !line[start..start + len].bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        end = start + len;
    }
    let rest = &line[end..];
    (!rest.trim().is_empty()).then_some((&line[..end], rest))
}

/// `drwxr-xr-x  2 owner group` with nothing after it: what a prefix looks like.
fn bare_prefix(line: &str) -> bool {
    entry(&format!("{line} x")).is_some_and(|(prefix, _)| prefix == line)
}

fn compact(text: &str) -> Option<String> {
    if text.contains(['\r', '\x1b']) {
        return None;
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::with_capacity(text.len());
    let mut folded = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let Some((prefix, _)) = entry(line) else {
            if bare_prefix(line) {
                return None;
            }
            out.push_str(line);
            out.push('\n');
            i += 1;
            continue;
        };
        let end = i
            + 1
            + lines[i + 1..]
                .iter()
                .take_while(|next| entry(next).is_some_and(|(p, _)| p == prefix))
                .count();
        let next_is_indented = lines.get(end).is_some_and(|next| next.starts_with(' '));
        if end - i >= 2 && !next_is_indented {
            folded = true;
            out.push_str(prefix);
            out.push('\n');
            for next in &lines[i..end] {
                out.push_str(&next[prefix.len()..]);
                out.push('\n');
            }
        } else {
            for next in &lines[i..end] {
                out.push_str(next);
                out.push('\n');
            }
        }
        i = end;
    }
    if !text.ends_with('\n') {
        out.pop();
    }
    folded.then_some(out)
}
