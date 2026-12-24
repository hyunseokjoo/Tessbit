use crate::{pipeline::warn, transcript};
use futures_executor::block_on;
use std::{
    io::{self, Read, Write},
    path::Path,
};
use tessbit::{
    FilterEngine, Filtered, Mode, REFERENCE_PLACEHOLDER, Result, Workspace,
    bit_policy::{BitPolicy, Toggle},
};

const REPEAT: &str = "repeat";
const CAP: &str = "cap";
const BLOCKS: &str = "blocks";
const MAX_CHARS: usize = 8_000;
const KEEP_CHARS: usize = 3_800;
const ERRORS: [&str; 4] = ["error", "fatal", "panicked", "failed"];

#[derive(Clone, Copy)]
pub struct Filters<'a> {
    pub mode: Mode,
    pub blocks: &'a [Mode],
}

pub struct Session<'a> {
    pub id: &'a str,
    pub label: Option<&'a str>,
    pub transcript: Option<&'a Path>,
}

pub fn shrink(
    ws: Option<&Workspace>,
    filters: Filters,
    session: Option<Session>,
    input: &[u8],
    cap: bool,
    out: &mut impl Write,
) -> io::Result<(&'static str, Filtered)> {
    let mut shown = Vec::new();
    let repeated = match (ws, session) {
        (Some(ws), Some(session)) => repeated(ws, filters, session, input, &mut shown)?,
        _ => None,
    };
    let (name, filtered) = match repeated {
        Some(filtered) => (REPEAT, filtered),
        None if filters.blocks.is_empty() => {
            let mode = filters.mode;
            (mode.name(), filter(ws, mode, input, &mut shown)?)
        }
        None => {
            let policy = ws.map(policy).unwrap_or_default();
            shorten(&policy, filters, input, &mut shown)?
        }
    };
    if cap
        && let Some(ws) = ws
        && let Some(filtered) = capped(ws, input, &shown, out)?
    {
        return Ok((CAP, filtered));
    }
    out.write_all(&shown)?;
    Ok((name, filtered))
}

pub fn record(ws: &Workspace, name: &str, filtered: Filtered, pipeline: bool) -> Result<()> {
    match Mode::parse(name) {
        Some(mode) if pipeline => block_on(ws.record_reduction(mode, filtered)),
        Some(mode) => block_on(ws.record(mode, filtered)),
        None if filtered.bytes.output_bytes < filtered.bytes.input_bytes => {
            block_on(ws.record_as(name, filtered))
        }
        None => Ok(()),
    }
}

pub fn policy(ws: &Workspace) -> BitPolicy {
    block_on(ws.bit_policy()).unwrap_or_else(|err| {
        warn(format_args!("tessbit: bit policy unavailable: {err}"));
        BitPolicy::default()
    })
}

pub fn filter(
    ws: Option<&Workspace>,
    mode: Mode,
    input: impl Read,
    out: impl Write,
) -> io::Result<Filtered> {
    let policy = match (ws, Toggle::for_mode(mode)) {
        (Some(ws), Some(_)) => policy(ws),
        _ => BitPolicy::default(),
    };
    policy.filter_with(mode, input, out, tessbit::filter)
}

fn shorten(
    policy: &BitPolicy,
    filters: Filters,
    input: &[u8],
    out: &mut Vec<u8>,
) -> io::Result<(&'static str, Filtered)> {
    let mut plain = Vec::new();
    let filtered = policy.filter_with(filters.mode, input, &mut plain, tessbit::filter)?;
    if policy.is_enabled(Toggle::CompressionLogs)
        && let Ok(text) = std::str::from_utf8(input)
        && let Some(text) = tessbit::shorten_blocks(text, filters.mode, filters.blocks)?
        && text.len() < plain.len()
    {
        let mut shown = Vec::new();
        let replaced = FilterEngine::replace(input, &text, &mut shown)?;
        if let (Ok(blocks), Ok(whole)) = (&replaced.tokens, &filtered.tokens)
            && blocks.output_tokens < whole.output_tokens
        {
            out.extend(shown);
            return Ok((BLOCKS, replaced));
        }
    }
    out.extend(plain);
    Ok((filters.mode.name(), filtered))
}

fn capped(
    ws: &Workspace,
    original: &[u8],
    shown: &[u8],
    out: &mut impl Write,
) -> io::Result<Option<Filtered>> {
    let Ok(text) = std::str::from_utf8(shown) else {
        return Ok(None);
    };
    if text.chars().count() <= MAX_CHARS || cut(text, REFERENCE_PLACEHOLDER).len() >= shown.len() {
        return Ok(None);
    }
    let Ok(reference) = block_on(ws.store_original(original)) else {
        return Ok(None);
    };
    let cut = cut(text, &reference);
    FilterEngine::replace(original, cut.as_bytes(), out).map(Some)
}

fn repeated(
    ws: &Workspace,
    filters: Filters,
    session: Session,
    input: &[u8],
    out: &mut impl Write,
) -> io::Result<Option<Filtered>> {
    let Some((agent, external)) = session.id.split_once(':') else {
        return Ok(None);
    };
    let policy = policy(ws);
    let shorter = |text: &[u8]| -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        shorten(&policy, filters, text, &mut out)?;
        Ok(out)
    };
    let visible = || transcript::visible(session.id, session.transcript);
    let Ok(Some(replaced)) = block_on(ws.repeat(
        agent,
        external,
        session.label,
        input,
        visible,
        |text: &[u8]| shorter(text).ok(),
    )) else {
        return Ok(None);
    };
    let candidate = shorter(&replaced)?;
    let filtered = FilterEngine::replace(input, &candidate, &mut *out)?;
    Ok(Some(filtered))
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
        let cut = cut(&text, REFERENCE_PLACEHOLDER);
        assert!(cut.len() < text.len() / 2);
        for line in errors {
            assert!(cut.contains(line), "{line}");
        }
        assert!(!cut.contains("plain a line 599 of") && !cut.contains("plain b line 0 of"));
    }
}
