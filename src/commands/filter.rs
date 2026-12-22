use super::{stage_input, warn, workspace};
use crate::{
    summarize::Summary,
    trailer::{self, Ending, STDERR, Trailed},
};
use futures_executor::block_on;
use std::io::{self, Read, Write};
use tessbit::{FilterEngine, Filtered, Mode, Result, Workspace};

pub const REPEAT: &str = "repeat";
pub const CAP: &str = "cap";
const LIMIT: u64 = 8 * 1024 * 1024;
const MAX_CHARS: usize = 8_000;
const KEEP_CHARS: usize = 3_800;
const PLACEHOLDER: &str = "orig_000000000000";
const ERRORS: [&str; 4] = ["error", "fatal", "panicked", "failed"];

pub fn relay(out: &mut impl Write) -> Result<()> {
    #[cfg(unix)]
    crate::pipeline::nest();
    if io::copy(&mut stage_input(true), out)? > 0 {
        out.write_all(STDERR)?;
    }
    out.flush()?;
    #[cfg(unix)]
    if crate::pipeline::detached() {
        crate::pipeline::drain_in_background();
    }
    Ok(())
}

#[derive(Default)]
struct Gap {
    lines: usize,
    chars: usize,
    partial: bool,
}

impl Gap {
    fn close(&mut self, out: &mut String, reference: &str) {
        if self.lines == 0 {
            return;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let size = match self.partial {
            true => format!("{} chars", self.chars),
            false => format!("{} lines", self.lines),
        };
        out.push_str(&format!(
            "… {size} omitted, restore: tessbit recall {reference}\n"
        ));
        *self = Self::default();
    }
}

fn cut(text: &str, reference: &str) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let edge = |lines: &mut dyn Iterator<Item = &&str>| {
        let mut budget = KEEP_CHARS;
        let whole = lines
            .take_while(|line| {
                let n = line.chars().count();
                let fits = n <= budget;
                if fits {
                    budget -= n;
                }
                fits
            })
            .count();
        (whole, budget)
    };
    let (head, head_left) = edge(&mut lines.iter());
    let (back, tail_left) = edge(&mut lines[head..].iter().rev());
    let tail = lines.len() - back;
    let mut out = String::new();
    let mut gap = Gap::default();
    for (at, line) in lines.iter().enumerate() {
        let n = line.chars().count();
        let long = n > KEEP_CHARS;
        let start = if long && at == head { head_left } else { 0 };
        let end = if long && at + 1 == tail { tail_left } else { 0 };
        let lower = line.to_ascii_lowercase();
        if at < head
            || at >= tail
            || start + end >= n
            || ERRORS.iter().any(|word| lower.contains(word))
        {
            gap.close(&mut out, reference);
            out.push_str(line);
            continue;
        }
        let byte = |chars: usize| {
            line.char_indices()
                .nth(chars)
                .map_or(line.len(), |(i, _)| i)
        };
        out.push_str(&line[..byte(start)]);
        gap.lines += 1;
        gap.chars += n - start - end;
        gap.partial |= start + end > 0;
        if end > 0 {
            gap.close(&mut out, reference);
            out.push_str(&line[byte(n - end)..]);
        }
    }
    gap.close(&mut out, reference);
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
                let mut input = Trailed::new(input);
                let filtered = super::filter(mode, &mut input, &mut *out)?;
                status = input.status();
                (mode.name(), filtered)
            } else {
                (mode.name(), super::filter(mode, input, &mut *out)?)
            }
        } else {
            let ending = match cap {
                true => trailer::strip(&mut bytes),
                false => Ending::default(),
            };
            status = ending.status;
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
            let capped = match (ending.clean, &ws) {
                (true, Some(ws)) => capped(ws, &bytes, &shown, &mut *out)?,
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
