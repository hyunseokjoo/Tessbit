use super::{Mode, diff, filter, logs, ls_long, matches, paths};
use std::{
    borrow::Cow,
    io::{self, Write},
    ops::Range,
};

pub(super) struct Run {
    pub(super) len: usize,
    pub(super) whole: bool,
}

pub fn shorten_blocks(text: &str, rest: Mode, modes: &[Mode]) -> io::Result<Option<Vec<u8>>> {
    if modes.is_empty() || logs::marked(text) {
        return Ok(None);
    }
    let text = match text.ends_with('\n') {
        true => Cow::Borrowed(text),
        false => Cow::Owned(format!("{text}\n")),
    };
    let mut out = Vec::new();
    let mut at = 0;
    let between = |range: Range<usize>, out: &mut Vec<u8>| -> io::Result<bool> {
        let mut shown = Vec::new();
        filter(rest, &text.as_bytes()[range], &mut shown)?;
        out.write_all(&shown)?;
        Ok(!logs::refers(&shown))
    };
    for (mode, range) in find(&text, modes) {
        let block = &text.as_bytes()[range.clone()];
        let mut shown = Vec::new();
        filter(mode, block, &mut shown)?;
        if shown == block {
            continue;
        }
        if !between(at..range.start, &mut out)? {
            return Ok(None);
        }
        out.extend(shown);
        at = range.end;
    }
    if at == 0 || !between(at..text.len(), &mut out)? {
        return Ok(None);
    }
    if matches!(text, Cow::Owned(_)) && out.pop() != Some(b'\n') {
        return Ok(None);
    }
    Ok(Some(out))
}

fn find(text: &str, modes: &[Mode]) -> Vec<(Mode, Range<usize>)> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let hits = match modes.contains(&Mode::Matches) {
        true => matches::hit_paths(&lines),
        false => Vec::new(),
    };
    let mut found = Vec::new();
    let (mut at, mut start) = (0, 0);
    while at < lines.len() {
        let rest = &lines[at..];
        let run = modes.iter().find_map(|&mode| {
            let run = match mode {
                Mode::Diff => diff::leading(rest),
                Mode::Matches => matches::leading(rest, &hits),
                Mode::LsLong => ls_long::leading(rest),
                Mode::Paths => paths::leading(rest),
                _ => return None,
            };
            (run.len > 0).then_some((mode, run))
        });
        let len = run.as_ref().map_or(1, |(_, run)| run.len);
        let end = start + rest[..len].iter().map(|line| line.len()).sum::<usize>();
        if let Some((mode, run)) = run
            && run.whole
            && !rest.get(len).is_some_and(|next| joins(mode, next, &hits))
        {
            found.push((mode, start..end));
        }
        at += len;
        start = end;
    }
    found
}

fn joins(mode: Mode, next: &str, hits: &[&str]) -> bool {
    match mode {
        Mode::Matches => matches::joins(next),
        Mode::LsLong => next.starts_with(' '),
        Mode::Paths => {
            matches::row(next, hits) || paths::joins(next) && ls_long::leading(&[next]).len == 0
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    fn assert_read_once(line: &'static str) {
        let modes = [Mode::Diff, Mode::Matches, Mode::LsLong, Mode::Paths];
        let (done, wait) = mpsc::channel();
        thread::spawn(move || {
            let found = find(&line.repeat(200_000), &modes);
            done.send(found.is_empty()).unwrap();
        });
        assert_eq!(wait.recv_timeout(Duration::from_secs(60)), Ok(true));
    }

    #[test]
    fn a_long_list_of_bare_names_is_read_once() {
        assert_read_once("modulename\n");
        assert_read_once("modulename\nothername\n");
    }

    #[test]
    fn a_long_run_of_separators_is_read_once() {
        assert_read_once("--\n");
    }
}
