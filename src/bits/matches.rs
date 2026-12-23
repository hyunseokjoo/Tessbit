use super::{blocks::Run, paths};
use std::borrow::Cow;
use std::collections::HashSet;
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
    let (number, _) = rest.split_once(':')?;
    (!path.is_empty()
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && !clock(path, rest))
    .then_some((path, rest))
}

fn clock(before: &str, rest: &str) -> bool {
    let words = before.trim_end_matches(|ch: char| ch.is_ascii_digit());
    matches!(before.len() - words.len(), 1 | 2)
        && words.ends_with([' ', '[', '('])
        && matches!(rest.as_bytes(), [a, b, b':', c, d, after @ ..]
            if [a, b, c, d].iter().all(|byte| byte.is_ascii_digit())
                && !after.first().is_some_and(u8::is_ascii_digit))
}

fn ambiguous(rest: &str) -> bool {
    let mut fields = rest.trim_end_matches(['\n', '\r']).split(':');
    fields.next();
    fields.next_back();
    fields.any(|field| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit()))
}

fn plain(line: &str) -> bool {
    let body = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);
    !body.chars().any(|ch| ch.is_control() && ch != '\t')
}

fn contexts<'a>(line: &'a str, paths: &[&'a str]) -> impl Iterator<Item = (&'a str, &'a str)> {
    line.match_indices('-').filter_map(move |(at, _)| {
        let (path, rest) = (&line[..at], &line[at + 1..]);
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0 && rest[digits..].starts_with('-') && paths.binary_search(&path).is_ok())
            .then_some((path, rest))
    })
}

fn unnumbered(line: &str) -> Option<(&str, &str)> {
    let (path, _) = line.split_once(':')?;
    if path.is_empty() || !path.contains(['/', '.']) || path.chars().any(char::is_whitespace) {
        return None;
    }
    Some((path, &line[path.len()..]))
}

fn separator(line: &str) -> bool {
    matches!(line, "--" | "--\n" | "--\r\n")
}

fn numbered(rest: &str) -> Option<(u64, char, &str)> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let sep = rest[digits..]
        .chars()
        .next()
        .filter(|c| matches!(c, ':' | '-'))?;
    Some((rest[..digits].parse().ok()?, sep, &rest[digits + 1..]))
}

fn hit(line: &str) -> Option<&str> {
    let (path, _) = record(line)?;
    let file = path.contains(['/', '.'])
        && path.starts_with(paths::name_start)
        && path.contains(char::is_alphabetic)
        && !path.contains(char::is_whitespace);
    (file && plain(line)).then_some(path)
}

pub(super) fn hit_paths<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut paths: Vec<_> = lines.iter().filter_map(|line| hit(line)).collect();
    paths.sort_unstable();
    paths.dedup();
    paths
}

pub(super) fn row(line: &str, paths: &[&str]) -> bool {
    hit(line).is_some() || contexts(line, paths).next().is_some()
}

pub(super) fn leading(lines: &[&str], paths: &[&str]) -> Run {
    if paths.is_empty() || !row(lines[0], paths) {
        return Run {
            len: 0,
            whole: false,
        };
    }
    let mut previous = None;
    let mut rises = |line| {
        let Some(path) = hit(line) else {
            return true;
        };
        let number = numbered(&line[path.len() + 1..]).map(|(number, _, _)| number);
        let earlier = previous.replace((path, number));
        earlier.is_none_or(|(earlier, last)| earlier != path || last < number)
    };
    let run = lines
        .iter()
        .take_while(|line| separator(line) || row(line, paths) && rises(line))
        .count();
    let last = lines[..run].iter().rposition(|line| !separator(line));
    let len = last.map_or(0, |last| last + 1);
    let hits = lines[..len].iter().filter(|line| hit(line).is_some());
    Run {
        len,
        whole: hits.count() >= 2,
    }
}

pub(super) fn joins(next: &str) -> bool {
    row_shaped(next) || path_shaped(next)
}

fn header_shaped(rest: &str) -> bool {
    match numbered(rest.trim_end_matches(['\n', '\r'])) {
        Some((_, '-', tail)) => numbered(tail).is_some_and(|(_, _, end)| end.is_empty()),
        _ => false,
    }
}

fn flush(output: &mut String, rests: &mut Vec<&str>) {
    let mut i = 0;
    while i < rests.len() {
        let run = match numbered(rests[i]) {
            Some((first, sep, _)) => rests[i..]
                .iter()
                .zip(std::iter::successors(Some(first), |n| n.checked_add(1)))
                .take_while(|(rest, n)| {
                    rest.strip_prefix(&format!("{n}{sep}"))
                        .is_some_and(|body| !body.is_empty())
                })
                .count(),
            None => 1,
        };
        if run >= 3 {
            let (first, sep, _) = numbered(rests[i]).unwrap();
            let last = first + (run as u64 - 1);
            output.push_str(&format!("{first}-{last}{sep}\n"));
            for rest in &rests[i..i + run] {
                output.push_str(numbered(rest).unwrap().2);
            }
            i += run;
        } else {
            output.push_str(rests[i]);
            i += 1;
        }
    }
    rests.clear();
}

fn row_shaped(line: &str) -> bool {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    line.starts_with(':') || (digits > 0 && line[digits..].starts_with([':', '-']))
}

fn path_shaped(line: &str) -> bool {
    let line = line.trim_end_matches(['\n', '\r']);
    line.contains(['/', '.']) && !line.contains(|ch: char| ch == ':' || ch.is_whitespace())
}

fn factor(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if !lines.iter().all(|line| plain(line)) {
        return None;
    }
    let mut paths: Vec<&str> = lines
        .iter()
        .filter_map(|line| Some(record(line)?.0))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let mut numbered = false;
    let mut unclear = HashSet::new();
    for &line in &lines {
        let hit = record(line);
        if let Some((path, rest)) = hit {
            if ambiguous(rest) {
                unclear.insert(path);
            } else {
                numbered = true;
            }
        }
        let owners: Vec<_> = hit.into_iter().chain(contexts(line, &paths)).collect();
        if owners.len() > 1 {
            unclear.extend(owners.iter().map(|&(path, _)| path));
        }
    }

    let mut output = String::with_capacity(text.len());
    let mut rests = Vec::new();
    let mut previous = None;
    for &line in &lines {
        if separator(line) {
            flush(&mut output, &mut rests);
            output.push_str(line);
            continue;
        }
        let found = if numbered {
            record(line).or_else(|| contexts(line, &paths).next())
        } else {
            unnumbered(line)
        };
        match found {
            Some((path, rest)) if !(numbered && unclear.contains(path)) => {
                if path == "--" || row_shaped(path) || header_shaped(rest) {
                    return None;
                }
                if previous != Some(path) {
                    flush(&mut output, &mut rests);
                    output.push_str(path);
                    output.push('\n');
                    previous = Some(path);
                }
                rests.push(rest);
            }
            _ => {
                if row_shaped(line) || (found.is_none() && path_shaped(line)) {
                    return None;
                }
                flush(&mut output, &mut rests);
                output.push_str(line);
                previous = None;
            }
        }
    }
    flush(&mut output, &mut rests);
    output
        .split_inclusive('\n')
        .all(|line| !line.starts_with("… "))
        .then_some(output)
}

pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    let original = || Cow::Borrowed(text.as_bytes());
    let Some(output) = factor(text) else {
        return original();
    };
    if output.len() >= text.len() || crate::tokens::check_token_spans(text, &output).is_err() {
        return original();
    }
    match (crate::count_tokens(text), crate::count_tokens(&output)) {
        (Ok(before), Ok(after)) if after < before => Cow::Owned(output.into_bytes()),
        _ => original(),
    }
}
