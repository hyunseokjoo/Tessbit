use std::io::{self, Write};

#[derive(Debug, Default, Clone, Copy)]
pub struct GitPushBit;

impl super::Bit for GitPushBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input).ok().and_then(compact) {
            Some(text) => output.write_all(text.as_bytes()),
            None => output.write_all(input),
        }
    }
}

const FAILURES: [&str; 5] = [
    " ! ",
    "error:",
    "fatal:",
    "remote: error:",
    "remote: fatal:",
];

fn remote(line: &str) -> Option<&str> {
    line.strip_prefix("remote:").map(str::trim_end)
}

fn banner(line: &str) -> bool {
    remote(line).is_some_and(|rest| {
        rest.starts_with(" Create a pull request for '")
            && rest.ends_with("' on GitHub by visiting:")
    })
}

fn banner_url(line: &str) -> bool {
    remote(line).is_some_and(|rest| {
        let url = rest.trim_start();
        url.len() < rest.len()
            && url.starts_with("https://")
            && url.contains("/pull/new/")
            && !url.contains(char::is_whitespace)
    })
}

fn compact(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines
        .iter()
        .any(|l| FAILURES.iter().any(|f| l.starts_with(f)))
    {
        return None;
    }
    let kept: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !banner(l) && !banner_url(l) && remote(l) != Some(""))
        .collect();
    (kept.len() < lines.len()).then(|| kept.join("\n"))
}
