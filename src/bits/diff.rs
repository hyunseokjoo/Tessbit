//! Conservative display compaction for unified diffs. Output is a reading aid,
//! not a patch. The `diff` Bit only drops redundant `diff --git` headers and is
//! lossless. `summary` also folds unchanged context runs into `=N` and keeps
//! only the ends of long added runs around `… N more added lines` (N lines
//! omitted); its caller must keep the original and print a recovery reference.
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

const MAX_INPUT: usize = 8 * 1024 * 1024;
const NO_NEWLINE: &str = "\\ No newline at end of file";
/// Lines kept at each end of a folded run of added lines.
const ADDED_HEAD: usize = 6;
const ADDED_TAIL: usize = 2;

/// Validate the entire patch before removing redundant git headers or context.
/// Unrecognized metadata, incomplete hunks and unmeasurable savings pass through.
pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    let original = Cow::Borrowed(text.as_bytes());
    if unsupported(text) {
        return original;
    }
    let Some(candidate) = parse(text, false, &mut 0) else {
        return original;
    };
    if candidate.len() >= text.len() || crate::tokens::check_token_spans(text, &candidate).is_err()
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

/// `(display, omitted context lines)`, or None when the diff is not fully valid.
pub fn summary(text: &str) -> Option<(String, usize)> {
    let mut omitted = 0;
    if unsupported(text) {
        return None;
    }
    let display = parse(text, true, &mut omitted)?;
    Some((display, omitted))
}

fn unsupported(text: &str) -> bool {
    text.len() > MAX_INPUT
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}

fn parse(text: &str, fold: bool, omitted: &mut usize) -> Option<String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut at = 0;
    let mut out = String::with_capacity(text.len());
    let mut compacted = false;
    while at < lines.len() {
        let start = at;
        let mut section = String::new();
        let mut section_omitted = 0;
        if file(&lines, &mut at, &mut section, fold, &mut section_omitted).is_some() {
            *omitted += section_omitted;
            out.push_str(&section);
            compacted = true;
            continue;
        }
        // An unsupported `diff --git` section (binary, rename, mode change)
        // stays verbatim up to the next section. Hunk body lines always start
        // with ' ', '+', '-' or '\', so they cannot fake that boundary.
        if !lines[start].starts_with("diff --git ") {
            return None;
        }
        at = start + 1;
        while lines
            .get(at)
            .is_some_and(|line| !line.starts_with("diff --git "))
        {
            at += 1;
        }
        lines[start..at].iter().for_each(|line| out.push_str(line));
    }
    compacted.then_some(out)
}

/// One complete file section, or None if any part is unsupported.
fn file(
    lines: &[&str],
    at: &mut usize,
    out: &mut String,
    fold: bool,
    omitted: &mut usize,
) -> Option<()> {
    let git = lines[*at].starts_with("diff --git ");
    let header = if git {
        let header = lines[*at];
        *at += 1;
        Some(header)
    } else {
        None
    };
    // `new file mode` / `deleted file mode` replace one side with /dev/null.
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
        if old_path != new_path || header != format!("diff --git {old} {new}\n") {
            return None;
        }
        // Only this exact, redundant path header is removed. Keep object IDs
        // and file mode from the index line, which are independent information.
    } else if old != new
        && old
            .strip_prefix("a/")
            .zip(new.strip_prefix("b/"))
            .is_none_or(|(old, new)| old != new)
    {
        // Different plain paths may encode a rename or an unsupported format.
        return None;
    }
    if let Some(line) = file_mode {
        out.push_str(line);
    }
    if let Some(index) = index {
        out.push_str(index);
    }
    out.push_str(old_line);
    out.push_str(new_line);
    *at += 2;
    let mut hunks = 0;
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
        hunk(lines, at, counts, &mut closed, out, fold, omitted)?;
        hunks += 1;
    }
    (hunks > 0).then_some(())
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
    // A created or deleted file states its mode on the preceding line.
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

// Ranges use zero-based boundaries so an insertion at -0,0 and +1,N
// starts at the same boundary. Checked arithmetic also rejects overflow.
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
    fold: bool,
    omitted: &mut usize,
) -> Option<()> {
    let mut context = 0;
    let mut added = Vec::new();
    let mut changed = false;
    while remaining != [0, 0] {
        let line = *lines.get(*at)?;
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
        if fold && consumed == [1, 1] && marker.is_none() {
            flush_added(&mut added, out, omitted);
            context += 1;
        } else if fold && consumed == [0, 1] && marker.is_none() {
            flush_context(&mut context, out, omitted);
            added.push(line);
        } else {
            flush_context(&mut context, out, omitted);
            flush_added(&mut added, out, omitted);
            out.push_str(line);
        }
        if let Some(marker) = marker {
            // A no-newline marker belongs to the immediately preceding body
            // line, never to a header or an omitted context run.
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
    flush_context(&mut context, out, omitted);
    flush_added(&mut added, out, omitted);
    changed.then_some(())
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

fn flush_context(count: &mut usize, out: &mut String, omitted: &mut usize) {
    if *count > 0 {
        out.push_str(&format!("={count}\n"));
        *omitted += *count;
        *count = 0;
    }
}
