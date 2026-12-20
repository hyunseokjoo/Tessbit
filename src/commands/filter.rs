use super::{stage_input, warn, workspace};
use crate::summarize::Summary;
use futures_executor::block_on;
use std::io::{self, BufRead, Read, Write};
use tessbit::{FilterEngine, Filtered, Mode, Result, Workspace};

pub const REPEAT: &str = "repeat";
pub const CAP: &str = "cap";
const LIMIT: u64 = 8 * 1024 * 1024;
const MAX_CHARS: usize = 8_000;
const KEEP_CHARS: usize = 3_800;
const PLACEHOLDER: &str = "orig_000000000000";
const EXIT: &[u8] = b"\n\x1etessbit-exit:";
const MAX_TRAILER: usize = EXIT.len() + 4;
const STDERR: &[u8] = b"\x1etessbit-stderr\n";
const ERRORS: [&str; 4] = ["error", "fatal", "panicked", "failed"];

fn exit_status(bytes: &mut Vec<u8>) -> Option<u8> {
    let at = bytes.windows(EXIT.len()).rposition(|w| w == EXIT)?;
    let rest = &bytes[at + EXIT.len()..];
    let end = rest.iter().position(|&b| b == b'\n')?;
    let digits = &rest[..end];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let code = std::str::from_utf8(digits).ok()?.parse().ok()?;
    bytes.drain(at..at + EXIT.len() + end + 1);
    Some(code)
}

fn unmark(bytes: &mut Vec<u8>) -> bool {
    let Some(at) = bytes.windows(STDERR.len()).position(|w| w == STDERR) else {
        return false;
    };
    bytes.drain(at..at + STDERR.len());
    true
}

pub fn relay(out: &mut impl Write) -> Result<()> {
    let mut input = io::BufReader::new(stage_input(true));
    if !input.fill_buf()?.is_empty() {
        out.write_all(STDERR)?;
    }
    io::copy(&mut input, out)?;
    out.flush()?;
    #[cfg(unix)]
    if crate::pipeline::detached() {
        crate::pipeline::drain_in_background();
    }
    Ok(())
}

struct Trailed<R> {
    inner: R,
    held: Vec<u8>,
    ended: bool,
    marked: bool,
    status: Option<u8>,
}

impl<R: Read> Read for Trailed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let keep = if self.ended { 0 } else { MAX_TRAILER };
            if !self.marked {
                self.marked = unmark(&mut self.held);
            }
            if self.held.len() > keep {
                let n = (self.held.len() - keep).min(buf.len());
                buf[..n].copy_from_slice(&self.held[..n]);
                self.held.drain(..n);
                return Ok(n);
            }
            if self.ended {
                return Ok(0);
            }
            let mut chunk = [0; 64 * 1024];
            match self.inner.read(&mut chunk) {
                Ok(0) => {
                    self.status = exit_status(&mut self.held);
                    self.ended = true;
                }
                Ok(n) => self.held.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
    }
}

fn cut(text: &str, reference: &str) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let edge = |lines: &mut dyn Iterator<Item = &&str>| {
        let mut budget = KEEP_CHARS;
        lines
            .take_while(|line| {
                let n = line.chars().count();
                let fits = n <= budget;
                budget = budget.saturating_sub(n);
                fits
            })
            .count()
    };
    let head = edge(&mut lines.iter());
    let tail = lines.len() - edge(&mut lines[head..].iter().rev());
    let mut out = String::new();
    let mut omitted = 0;
    let marker = |out: &mut String, omitted: &mut usize| {
        if *omitted > 0 {
            out.push_str(&format!(
                "… {omitted} lines omitted, restore: tessbit recall {reference}\n"
            ));
            *omitted = 0;
        }
    };
    for (at, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        if at < head || at >= tail || ERRORS.iter().any(|word| lower.contains(word)) {
            marker(&mut out, &mut omitted);
            out.push_str(line);
        } else {
            omitted += 1;
        }
    }
    marker(&mut out, &mut omitted);
    out
}

pub fn capped(
    ws: &Workspace,
    original: &[u8],
    shown: &[u8],
    out: &mut impl Write,
) -> io::Result<Option<Filtered>> {
    let Ok(text) = std::str::from_utf8(shown) else {
        return Ok(None);
    };
    if text.chars().count() <= MAX_CHARS || cut(text, PLACEHOLDER).len() >= shown.len() {
        return Ok(None);
    }
    let Ok(reference) = block_on(ws.store_original(original)) else {
        return Ok(None);
    };
    let cut = cut(text, &reference);
    FilterEngine::new(&[&Summary(cut.as_bytes())])
        .filter(original, out)
        .map(Some)
}

pub fn repeated(
    ws: &Workspace,
    mode: Mode,
    session: &str,
    label: Option<&str>,
    input: &[u8],
    out: &mut impl Write,
) -> io::Result<Option<Filtered>> {
    let Some((agent, external)) = session.split_once(':') else {
        return Ok(None);
    };
    let policy = super::policy(ws);
    let shorter = |text: &[u8]| -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        policy.filter_with(mode, text, &mut out, tessbit::filter)?;
        Ok(out)
    };
    let plain = shorter(input)?.len();
    let accept = |text: &[u8]| shorter(text).is_ok_and(|out| out.len() < plain);
    let Ok(Some(replaced)) = block_on(ws.repeat(agent, external, label, input, accept)) else {
        return Ok(None);
    };
    let candidate = shorter(&replaced)?;
    let filtered = FilterEngine::new(&[&Summary(&candidate)]).filter(input, &mut *out)?;
    Ok(Some(filtered))
}

pub fn filter(
    mode: Mode,
    store: bool,
    pipeline: bool,
    session: Option<String>,
    label: Option<String>,
    cap: bool,
    out: &mut impl Write,
) -> Result<u8> {
    let mut input = stage_input(pipeline);
    let mut status = 0;
    let (name, filtered) = if store {
        let input = {
            let mut bytes = Vec::new();
            input.read_to_end(&mut bytes)?;
            bytes
        };
        match workspace().and_then(|ws| block_on(ws.store_original(&input))) {
            Ok(reference) => {
                let filtered = super::filter(mode, &input[..], &mut *out)?;
                out.flush()?;
                eprintln!("tessbit: original stored; restore with: tessbit recall {reference}");
                (mode.name(), filtered)
            }
            Err(_) => {
                out.write_all(&input)?;
                out.flush()?;
                eprintln!("tessbit: original storage unavailable; returned original input");
                return Ok(0);
            }
        }
    } else if cap || session.is_some() {
        let mut bytes = Vec::new();
        input.by_ref().take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            let input = io::Cursor::new(bytes).chain(input);
            if cap {
                let mut input = Trailed {
                    inner: input,
                    held: Vec::new(),
                    ended: false,
                    marked: false,
                    status: None,
                };
                let filtered = super::filter(mode, &mut input, &mut *out)?;
                status = input.status.unwrap_or(0);
                (mode.name(), filtered)
            } else {
                (mode.name(), super::filter(mode, input, &mut *out)?)
            }
        } else {
            let code = if cap { exit_status(&mut bytes) } else { None };
            status = code.unwrap_or(0);
            let stderr = cap && unmark(&mut bytes);
            let ws = workspace().ok();
            let mut shown = Vec::new();
            let repeated = match (&ws, &session) {
                (Some(ws), Some(session)) => {
                    repeated(ws, mode, session, label.as_deref(), &bytes, &mut shown)?
                }
                _ => None,
            };
            let (name, filtered) = match repeated {
                Some(filtered) => (REPEAT, filtered),
                None => (mode.name(), super::filter(mode, &bytes[..], &mut shown)?),
            };
            let capped = match (code, stderr, &ws) {
                (Some(0), false, Some(ws)) => capped(ws, &bytes, &shown, &mut *out)?,
                _ => None,
            };
            match capped {
                Some(filtered) => (CAP, filtered),
                None => {
                    out.write_all(&shown)?;
                    (name, filtered)
                }
            }
        }
    } else {
        (mode.name(), super::filter(mode, input, &mut *out)?)
    };
    #[cfg(unix)]
    if crate::pipeline::detached() {
        out.flush()?;
        crate::pipeline::drain_in_background();
    }
    let recorded = workspace().and_then(|ws| match Mode::parse(name) {
        Some(mode) if pipeline => block_on(ws.record_reduction(mode, filtered)),
        Some(mode) => block_on(ws.record(mode, filtered)),
        None if filtered.bytes.output_bytes < filtered.bytes.input_bytes => {
            block_on(ws.record_as(name, filtered))
        }
        None => Ok(()),
    });
    if let Err(err) = recorded {
        warn(format_args!("tessbit: statistics unavailable: {err}"));
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_word_keeps_its_line_whatever_the_case() {
        let filler = |side: &str| -> String {
            (0..600)
                .map(|i| format!("plain {side} line {i} of output\n"))
                .collect()
        };
        let errors = [
            "build ErRoR in step 4\n",
            "FaTaL: disk is gone\n",
            "thread 'x' PaNiCkEd at src/a.rs\n",
            "test b ... fAiLeD\n",
        ];
        let text = format!("{}{}{}", filler("a"), errors.concat(), filler("b"));
        let cut = cut(&text, PLACEHOLDER);
        assert!(cut.len() < text.len() / 2);
        for line in errors {
            assert!(cut.contains(line), "{line}");
        }
        assert!(!cut.contains("plain a line 599 of") && !cut.contains("plain b line 0 of"));
    }
}
