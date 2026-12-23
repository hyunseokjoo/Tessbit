mod cargo;
mod gh;
mod gh_checks;
mod git_log;
mod git_show;
mod jest;
mod json;
mod logs;
mod pytest;
mod rust;
mod tsc;
mod vitest;

use std::{
    ffi::OsStr,
    io::{self, Read, Write},
};
use tessbit::{FilterEngine, Filtered, MAX_INPUT, Mode, REFERENCE_PLACEHOLDER};

#[derive(Debug, PartialEq)]
pub enum Kind {
    CargoBuild,
    CargoTest,
    Pytest,
    Diff,
    Logs,
    Json,
    Vitest,
    Tsc,
    GhList,
    GhChecks,
    GitLog,
    GitShow,
    Jest,
}

impl Kind {
    pub(crate) const ALL: [Self; 13] = [
        Self::CargoBuild,
        Self::CargoTest,
        Self::Pytest,
        Self::Diff,
        Self::Logs,
        Self::Json,
        Self::Vitest,
        Self::Tsc,
        Self::GhList,
        Self::GhChecks,
        Self::GitLog,
        Self::GitShow,
        Self::Jest,
    ];

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "cargo-check" | "cargo-clippy" => Some(Self::CargoBuild),
            _ => Self::ALL.into_iter().find(|kind| kind.name() == name),
        }
    }

    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::CargoBuild => "cargo-build",
            Self::CargoTest => "cargo-test",
            Self::Pytest => "pytest",
            Self::Diff => "diff",
            Self::Logs => "logs",
            Self::Json => "json",
            Self::Vitest => "vitest",
            Self::Tsc => "tsc",
            Self::GhList => "gh-list",
            Self::GhChecks => "gh-checks",
            Self::GitLog => "git-log",
            Self::GitShow => "git-show",
            Self::Jest => "jest",
        }
    }

    pub fn fallback(&self) -> Mode {
        match self {
            Self::Diff => Mode::Diff,
            Self::GitShow => Mode::Text,
            _ => Mode::Logs,
        }
    }

    fn summarize(self, text: &str) -> Option<(String, usize)> {
        match self {
            Self::CargoBuild => cargo::summarize(text),
            Self::CargoTest => rust::tests(text),
            Self::Pytest => pytest::summarize(text),
            Self::Diff => tessbit::diff_summary(text),
            Self::Logs => logs::summarize(text),
            Self::Json => json::summarize(text),
            Self::Vitest => vitest::summarize(text),
            Self::Tsc => tsc::summarize(text),
            Self::GhList => gh::summarize(text),
            Self::GhChecks => gh_checks::summarize(text),
            Self::GitLog => git_log::summarize(text),
            Self::GitShow => git_show::summarize(text),
            Self::Jest => jest::summarize(text),
        }
    }
}

fn readable(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    let binary = text.contains(['\0', '\x1b']);
    (!binary && text.lines().all(|line| line.len() <= 64 * 1024)).then_some(text)
}

fn smaller(output: &str, text: &str) -> bool {
    output.len() < text.len()
        && tessbit::count_tokens(output)
            .is_ok_and(|n| tessbit::count_tokens(text).is_ok_and(|limit| n < limit))
}

fn lossless(kind: &Kind, bytes: &[u8]) -> Option<String> {
    if *kind != Kind::Json {
        return None;
    }
    let text = readable(bytes)?;
    json::lossless(text).filter(|output| smaller(output, text))
}

fn keep_command(file: &OsStr) -> Option<String> {
    let path = file.to_str()?;
    if path.is_empty()
        || path.starts_with('-')
        || !path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c))
    {
        return None;
    }
    Some(format!("cat -- {path}"))
}

fn candidate(kind: Kind, bytes: &[u8], lossless: Option<&str>, restore: &str) -> Option<String> {
    let text = readable(bytes)?;
    let (mut output, omitted) = kind.summarize(text)?;
    if omitted == 0 {
        return None;
    }
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(&format!("[{omitted} omitted | {restore}]\n"));
    smaller(&output, lossless.unwrap_or(text)).then_some(output)
}

#[cfg(unix)]
fn save(file: &OsStr, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut original = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(file)?;
    original.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    original.write_all(bytes)?;
    original.sync_all()
}

#[cfg(not(unix))]
fn save(_: &OsStr, _: &[u8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn run(
    kind: Kind,
    file: &OsStr,
    mut input: impl Read,
    mut output: impl Write,
) -> io::Result<()> {
    let mut bytes = Vec::new();
    input.by_ref().take(MAX_INPUT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT {
        output.write_all(&bytes)?;
        io::copy(&mut input, &mut output)?;
        return Ok(());
    }
    let lossless = lossless(&kind, &bytes);
    if let Some(restore) = keep_command(file)
        && let Some(shorter) = candidate(kind, &bytes, lossless.as_deref(), &restore)
        && save(file, &bytes).is_ok()
    {
        return output.write_all(shorter.as_bytes());
    }
    output.write_all(lossless.as_ref().map_or(&bytes, |text| text.as_bytes()))
}

pub fn stored(
    kind: Kind,
    input: &mut dyn Read,
    output: &mut dyn Write,
    save: impl FnOnce(&[u8]) -> Option<String>,
    fallback: impl FnOnce(Mode, &mut dyn Read, &mut dyn Write) -> io::Result<Filtered>,
) -> io::Result<(String, Filtered)> {
    let name = format!("summary-{}", kind.name());
    let mode = kind.fallback();
    let mut bytes = Vec::new();
    input.take(MAX_INPUT + 1).read_to_end(&mut bytes)?;
    let whole = bytes.len() as u64 <= MAX_INPUT;
    let lossless = whole.then(|| lossless(&kind, &bytes)).flatten();
    if whole
        && let Some(mut summary) = candidate(
            kind,
            &bytes,
            lossless.as_deref(),
            &format!("tessbit recall {REFERENCE_PLACEHOLDER}"),
        )
        && let Some(reference) = save(&bytes)
        && reference.len() == REFERENCE_PLACEHOLDER.len()
        && let Some(at) = summary.rfind(REFERENCE_PLACEHOLDER)
    {
        summary.replace_range(at..at + REFERENCE_PLACEHOLDER.len(), &reference);
        let filtered = FilterEngine::replace(&bytes, summary.as_bytes(), output)?;
        return Ok((name, filtered));
    }
    if let Some(lossless) = lossless {
        let mut shown = Vec::new();
        let filtered = fallback(mode, &mut &bytes[..], &mut shown)?;
        if shown.len() <= lossless.len() {
            output.write_all(&shown)?;
            return Ok((mode.name().to_owned(), filtered));
        }
        let filtered = FilterEngine::replace(&bytes, lossless.as_bytes(), output)?;
        return Ok((name, filtered));
    }
    let filtered = fallback(mode, &mut io::Cursor::new(bytes).chain(input), output)?;
    Ok((mode.name().to_owned(), filtered))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_recall_skips_a_summary_whose_reference_costs_the_saving() {
        let text = "ok\n".repeat(8);
        assert!(candidate(Kind::Logs, text.as_bytes(), None, "").is_some());
        let mut output = Vec::new();
        let (name, _) = stored(
            Kind::Logs,
            &mut text.as_bytes(),
            &mut output,
            |_| panic!("an unused original was stored"),
            |mode, input, output| tessbit::filter(mode, input, output).map_err(io::Error::other),
        )
        .unwrap();
        assert_eq!(name, "logs");
        let mut logs = Vec::new();
        tessbit::filter(Mode::Logs, text.as_bytes(), &mut logs).unwrap();
        assert_eq!(output, logs);
    }
}
