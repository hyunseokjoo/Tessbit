use super::blocks::Run;
use std::borrow::Cow;
use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct DiffBit;

impl super::Bit for DiffBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input) {
            Ok(text) => output.write_all(&compact(text)),
            Err(_) => output.write_all(input),
        }
    }
}

const NO_NEWLINE: &str = "\\ No newline at end of file";
const GIT: &str = "diff --git ";
const CUT: &str = "… input ends inside this hunk\n";
const ADDED_HEAD: usize = 6;
const ADDED_TAIL: usize = 2;

#[derive(Clone, Copy, PartialEq)]
enum Fold {
    Nothing,
    Context,
    ContextAndAdded,
}

pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    let original = Cow::Borrowed(text.as_bytes());
    if unsupported(text) {
        return original;
    }
    let Some(candidate) = parse(text, Fold::Nothing, &mut 0) else {
        return original;
    };
    if candidate.len() >= text.len()
        || restore(&candidate) != text
        || crate::tokens::check_token_spans(text, &candidate).is_err()
    {
        return original;
    }
    match (
        crate::tokens::count_tokens(text),
        crate::tokens::count_tokens(&candidate),
    ) {
        (Ok(before), Ok(after)) if after <= before => Cow::Owned(candidate.into_bytes()),
        _ => original,
    }
}

pub fn summary(text: &str) -> Option<(String, usize)> {
    let mut omitted = 0;
    if unsupported(text) {
        return None;
    }
    let display = parse(text, Fold::ContextAndAdded, &mut omitted)?;
    Some((display, omitted))
}

pub(super) fn leading(lines: &[&str]) -> Run {
    let mut len = 0;
    while lines.get(len).is_some_and(|line| line.starts_with(GIT))
        && let Some(section) = file(lines, len, Fold::Nothing)
    {
        len = section.end;
    }
    Run { len, whole: true }
}

fn unsupported(text: &str) -> bool {
    text.len() as u64 > super::MAX_INPUT
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}

fn parse(text: &str, fold: Fold, omitted: &mut usize) -> Option<String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut at = 0;
    let mut out = String::with_capacity(text.len());
    let mut compacted = false;
    while at < lines.len() {
        let section = match file(&lines, at, fold) {
            Some(section) if section.cut && fold == Fold::ContextAndAdded => {
                file(&lines, at, Fold::Context)
            }
            section => section,
        };
        if let Some(section) = section {
            *omitted += section.omitted;
            out.push_str(&section.text);
            at = section.end;
            compacted = true;
            continue;
        }
        let git = lines[at].starts_with(GIT);
        out.push_str(lines[at]);
        at += 1;
        while git && lines.get(at).is_some_and(|line| !line.starts_with(GIT)) {
            out.push_str(lines[at]);
            at += 1;
        }
    }
    compacted.then_some(out)
}

fn restore(text: &str) -> String {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut at = 0;
    let mut out = String::with_capacity(text.len());
    let mut open = None;
    while at < lines.len() {
        let mut end = at + 1;
        if lines[at].starts_with(GIT) {
            open = Some(lines[at]);
        } else if let Some((header, len)) = headless(&lines[at..]) {
            if open.take() != Some(header.as_str()) {
                out.push_str(&header);
            }
            end = at + len;
        }
        lines[at..end].iter().for_each(|line| out.push_str(line));
        at = end;
    }
    out
}

fn headless(lines: &[&str]) -> Option<(String, usize)> {
    let at = lines
        .iter()
        .take(3)
        .position(|line| line.starts_with("--- "))?;
    let metadata = ["new file mode ", "deleted file mode ", "index "];
    if !lines[..at]
        .iter()
        .all(|line| metadata.iter().any(|prefix| line.starts_with(prefix)))
        || !lines.get(at + 2)?.starts_with("@@ ")
    {
        return None;
    }
    let old = path(lines[at], "--- ").and_then(|path| path.strip_prefix("a/"));
    let new = path(lines[at + 1], "+++ ").and_then(|path| path.strip_prefix("b/"));
    let name = match (old, new) {
        (Some(old), Some(new)) if old == new => new,
        (None, Some(new)) if lines[at] == "--- /dev/null\n" => new,
        (Some(old), None) if lines[at + 1] == "+++ /dev/null\n" => old,
        _ => return None,
    };
    Some((format!("{GIT}a/{name} b/{name}\n"), at + 2))
}

struct Section {
    text: String,
    omitted: usize,
    end: usize,
    cut: bool,
}

fn file(lines: &[&str], mut at: usize, fold: Fold) -> Option<Section> {
    let (mut text, mut omitted) = (String::new(), 0);
    header(lines, &mut at, &mut text, fold, &mut omitted)?;
    let cut = hunks(lines, &mut at, &mut text, fold, &mut omitted)?;
    Some(Section {
        text,
        omitted,
        end: at,
        cut,
    })
}

fn header(
    lines: &[&str],
    at: &mut usize,
    out: &mut String,
    fold: Fold,
    omitted: &mut usize,
) -> Option<()> {
    let git = lines[*at].starts_with(GIT);
    let header = if git {
        let header = lines[*at];
        *at += 1;
        Some(header)
    } else {
        None
    };
    let created = git.then(|| lines.get(*at)).flatten().and_then(|line| {
        let mode = |prefix| {
            line.strip_prefix(prefix)
                .is_some_and(|m| matches!(m, "100644\n" | "100755\n"))
        };
        if mode("new file mode ") {
            Some(true)
        } else if mode("deleted file mode ") {
            Some(false)
        } else {
            None
        }
    });
    let file_mode = created.map(|_| {
        let line = lines[*at];
        *at += 1;
        line
    });
    let index = if git && lines.get(*at)?.starts_with("index ") {
        let line = lines[*at];
        validate_index(line, created.is_some())?;
        *at += 1;
        Some(line)
    } else {
        None
    };
    let old_line = *lines.get(*at)?;
    let new_line = *lines.get(*at + 1)?;
    let null = |line: &str, prefix: &str| line.strip_prefix(prefix) == Some("/dev/null\n");
    let (old, new) = match created {
        Some(true) if null(old_line, "--- ") => {
            let new = path(new_line, "+++ ")?;
            (format!("a/{}", new.strip_prefix("b/")?), new.to_owned())
        }
        Some(false) if null(new_line, "+++ ") => {
            let old = path(old_line, "--- ")?;
            (old.to_owned(), format!("b/{}", old.strip_prefix("a/")?))
        }
        Some(_) => return None,
        None => (
            path(old_line, "--- ")?.to_owned(),
            path(new_line, "+++ ")?.to_owned(),
        ),
    };
    if let Some(header) = header {
        let old_path = old.strip_prefix("a/")?;
        let new_path = new.strip_prefix("b/")?;
        if old_path != new_path || header != format!("{GIT}{old} {new}\n") {
            return None;
        }
    } else if old != new
        && old
            .strip_prefix("a/")
            .zip(new.strip_prefix("b/"))
            .is_none_or(|(old, new)| old != new)
    {
        return None;
    }
    let name = new
        .strip_prefix("b/")
        .filter(|name| fold != Fold::Nothing && git && !name.starts_with(['-', '+', '=', '…']));
    if let Some(name) = name {
        let mode = file_mode.filter(|line| line.ends_with(" 100755\n"));
        out.push_str(mode.unwrap_or_default());
        let kind = match created {
            Some(true) => "new ",
            Some(false) => "deleted ",
            None => "",
        };
        out.push_str(&format!("{kind}{name}\n"));
        *omitted += 3 + usize::from(index.is_some()) + usize::from(file_mode != mode);
    } else {
        for line in [file_mode, index].into_iter().flatten() {
            out.push_str(line);
        }
        out.push_str(old_line);
        out.push_str(new_line);
    }
    *at += 2;
    Some(())
}

fn hunks(
    lines: &[&str],
    at: &mut usize,
    out: &mut String,
    fold: Fold,
    omitted: &mut usize,
) -> Option<bool> {
    let mut count = 0;
    let mut cut = false;
    let mut ends = [0; 2];
    let mut closed = [false; 2];
    while lines.get(*at).is_some_and(|line| line.starts_with("@@ ")) {
        let header = lines[*at];
        let ranges = hunk_header(header)?;
        let starts = [ranges[0].0, ranges[1].0];
        let counts = [ranges[0].1, ranges[1].1];
        let gaps = [
            starts[0].checked_sub(ends[0])?,
            starts[1].checked_sub(ends[1])?,
        ];
        if gaps[0] != gaps[1] || closed.iter().any(|&ended| ended) {
            return None;
        }
        ends = [
            starts[0].checked_add(counts[0])?,
            starts[1].checked_add(counts[1])?,
        ];
        out.push_str(header);
        *at += 1;
        cut = hunk(lines, at, counts, &mut closed, out, fold, omitted)?;
        count += 1;
    }
    (count > 0).then_some(cut)
}

fn path<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let path = line.strip_prefix(prefix)?.strip_suffix('\n')?;
    if path.is_empty()
        || path == "/dev/null"
        || path
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\\')
    {
        return None;
    }
    Some(path)
}

fn validate_index(line: &str, created_or_deleted: bool) -> Option<()> {
    let body = line.strip_prefix("index ")?.strip_suffix('\n')?;
    let hashes = if created_or_deleted {
        body
    } else {
        let (hashes, mode) = body.split_once(' ')?;
        if !matches!(mode, "100644" | "100755") {
            return None;
        }
        hashes
    };
    let (old, new) = hashes.split_once("..")?;
    for hash in [old, new] {
        if !(4..=64).contains(&hash.len()) || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
    }
    (old.len() == new.len()).then_some(())
}

fn range(text: &str, sign: char) -> Option<(usize, usize)> {
    let text = text.strip_prefix(sign)?;
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let number = |s: &str| {
        if s.is_empty()
            || (s.len() > 1 && s.starts_with('0'))
            || !s.bytes().all(|c| c.is_ascii_digit())
        {
            None
        } else {
            s.parse::<usize>().ok()
        }
    };
    let start = number(start)?;
    let count = number(count)?;
    let boundary = if count == 0 {
        start
    } else {
        start.checked_sub(1)?
    };
    boundary.checked_add(count)?;
    Some((boundary, count))
}

fn hunk_header(line: &str) -> Option<[(usize, usize); 2]> {
    let line = line.strip_prefix("@@ ")?.strip_suffix('\n')?;
    let (ranges, section) = line.split_once(" @@")?;
    if !section.is_empty() && !section.starts_with(' ') {
        return None;
    }
    let (old, new) = ranges.split_once(' ')?;
    let ranges = [range(old, '-')?, range(new, '+')?];
    (ranges[0].1 > 0 || ranges[1].1 > 0).then_some(ranges)
}

fn hunk(
    lines: &[&str],
    at: &mut usize,
    mut remaining: [usize; 2],
    closed: &mut [bool; 2],
    out: &mut String,
    fold: Fold,
    omitted: &mut usize,
) -> Option<bool> {
    let mut context = 0;
    let mut added = Vec::new();
    let mut changed = false;
    let start = out.len();
    let (first, omitted_before) = (*at, *omitted);
    while remaining != [0, 0] && *at < lines.len() {
        let line = lines[*at];
        if !line.ends_with('\n') {
            return None;
        }
        let consumed = match line.as_bytes().first()? {
            b' ' => [1, 1],
            b'-' => [1, 0],
            b'+' => [0, 1],
            _ => return None,
        };
        for side in 0..2 {
            if consumed[side] > 0 && closed[side] {
                return None;
            }
            remaining[side] = remaining[side].checked_sub(consumed[side])?;
        }
        *at += 1;
        let marker = lines
            .get(*at)
            .filter(|line| line.strip_suffix('\n').unwrap_or(line) == NO_NEWLINE);
        changed |= consumed != [1, 1];
        let shown = out.len() > start;
        if fold != Fold::Nothing && consumed == [1, 1] && marker.is_none() {
            flush_added(&mut added, out, omitted);
            context += 1;
        } else if fold == Fold::ContextAndAdded && consumed == [0, 1] && marker.is_none() {
            flush_context(&mut context, out, omitted, shown);
            added.push(line);
        } else {
            flush_context(&mut context, out, omitted, shown);
            flush_added(&mut added, out, omitted);
            out.push_str(line);
        }
        if let Some(marker) = marker {
            if remaining != [0, 0] && !marker.ends_with('\n') {
                return None;
            }
            for side in 0..2 {
                if consumed[side] > 0 {
                    if remaining[side] != 0 {
                        return None;
                    }
                    closed[side] = true;
                }
            }
            out.push_str(marker);
            *at += 1;
        }
    }
    flush_context(&mut context, out, omitted, false);
    flush_added(&mut added, out, omitted);
    let cut = remaining != [0, 0];
    if fold != Fold::Nothing && (cut || runs_on(&lines[*at..])) {
        out.truncate(start);
        *omitted = omitted_before;
        lines[first..*at].iter().for_each(|line| out.push_str(line));
        if cut {
            out.push_str(CUT);
        }
    }
    (changed || cut).then_some(cut)
}

fn runs_on(rest: &[&str]) -> bool {
    let next_file =
        matches!(rest, [old, new, ..] if old.starts_with("--- ") && new.starts_with("+++ "));
    !next_file
        && rest
            .first()
            .is_some_and(|line| line.starts_with([' ', '-', '+']))
}

fn flush_added(lines: &mut Vec<&str>, out: &mut String, omitted: &mut usize) {
    let hidden = lines.len().saturating_sub(ADDED_HEAD + ADDED_TAIL);
    if hidden > 1 {
        lines[..ADDED_HEAD]
            .iter()
            .for_each(|line| out.push_str(line));
        out.push_str(&format!("… {hidden} more added lines\n"));
        lines[lines.len() - ADDED_TAIL..]
            .iter()
            .for_each(|line| out.push_str(line));
        *omitted += hidden;
    } else {
        lines.iter().for_each(|line| out.push_str(line));
    }
    lines.clear();
}

fn flush_context(count: &mut usize, out: &mut String, omitted: &mut usize, shown: bool) {
    if *count > 0 {
        if shown {
            out.push_str(&format!("={count}\n"));
        }
        *omitted += *count;
        *count = 0;
    }
}
