//! `wc` over several files, without alignment and repeated directories.
//!
//! Each `   N path` line loses its padding and its directory: a `dir/` line
//! starts every run of files in one directory, and the files below it keep
//! only their counts and basenames. The last line is always wc's own
//! `N total`. Counts stay as they were, so the original can be rebuilt line
//! for line (apart from padding). Paths with whitespace, CRLF, a single file,
//! a root file after a directory, or anything else pass through.

use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct WcBit;

impl super::Bit for WcBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input).ok().and_then(compact) {
            Some(text) => output.write_all(text.as_bytes()),
            None => output.write_all(input),
        }
    }
}

/// `   12   345 path` → (["12", "345"], "path").
fn entry(line: &str) -> Option<(Vec<&str>, &str)> {
    let mut rest = line.strip_suffix('\n')?;
    let mut counts = Vec::new();
    loop {
        rest = rest.trim_start_matches(' ');
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || !rest[digits..].starts_with(' ') {
            break;
        }
        counts.push(&rest[..digits]);
        rest = &rest[digits..];
    }
    (!counts.is_empty() && !rest.is_empty() && !rest.contains(char::is_whitespace))
        .then_some((counts, rest))
}

fn compact(text: &str) -> Option<String> {
    let entries = text
        .split_inclusive('\n')
        .map(entry)
        .collect::<Option<Vec<_>>>()?;
    let (total, files) = entries.split_last()?;
    if total.1 != "total" || files.len() < 2 {
        return None;
    }

    let mut result = String::new();
    let mut current = "";
    for (counts, path) in files {
        let (directory, name) = path.split_at(path.rfind('/').map_or(0, |slash| slash + 1));
        if name.is_empty() || (directory.is_empty() && !current.is_empty()) {
            return None;
        }
        if directory != current {
            result.push_str(directory);
            result.push('\n');
            current = directory;
        }
        result.push_str(&counts.join(" "));
        result.push(' ');
        result.push_str(name);
        result.push('\n');
    }
    result.push_str(&total.0.join(" "));
    result.push_str(" total\n");
    Some(result)
}
