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
use tessbit::{Bit, FilterEngine, Filtered, Mode};

const LIMIT: u64 = 8 * 1024 * 1024;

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
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "cargo-build" | "cargo-check" | "cargo-clippy" => Some(Self::CargoBuild),
            "cargo-test" => Some(Self::CargoTest),
            "pytest" => Some(Self::Pytest),
            "diff" => Some(Self::Diff),
            "logs" => Some(Self::Logs),
            "json" => Some(Self::Json),
            "vitest" => Some(Self::Vitest),
            "tsc" => Some(Self::Tsc),
            "gh-list" => Some(Self::GhList),
            "gh-checks" => Some(Self::GhChecks),
            "git-log" => Some(Self::GitLog),
            "git-show" => Some(Self::GitShow),
            "jest" => Some(Self::Jest),
            _ => None,
        }
    }

    fn name(&self) -> &'static str {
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

fn candidate(kind: Kind, bytes: &[u8], restore: &str) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.contains(['\0', '\x1b']) || text.lines().any(|line| line.len() > 64 * 1024) {
        return None;
    }
    let (mut output, omitted) = kind.summarize(text)?;
    if omitted == 0 {
        return None;
    }
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(&format!("[{omitted} omitted | {restore}]\n"));
    if output.len() >= bytes.len()
        || tessbit::count_tokens(&output).ok()? >= tessbit::count_tokens(text).ok()?
    {
        return None;
    }
    Some(output)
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
    input.by_ref().take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        output.write_all(&bytes)?;
        io::copy(&mut input, &mut output)?;
        return Ok(());
    }
    if let Some(restore) = keep_command(file)
        && let Some(shorter) = candidate(kind, &bytes, &restore)
        && save(file, &bytes).is_ok()
    {
        return output.write_all(shorter.as_bytes());
    }
    output.write_all(&bytes)
}

const PLACEHOLDER: &str = "tessbit recall orig_000000000000";

pub(crate) struct Summary<'a>(pub(crate) &'a [u8]);

impl Bit for Summary<'_> {
    fn filter(&self, _: &[u8], output: &mut dyn Write) -> io::Result<()> {
        output.write_all(self.0)
    }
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
    input.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 <= LIMIT
        && let Some(mut summary) = candidate(kind, &bytes, PLACEHOLDER)
        && let Some(reference) = save(&bytes)
        && reference.len() + 15 == PLACEHOLDER.len()
        && let Some(at) = summary.rfind(PLACEHOLDER)
    {
        summary.replace_range(at + 15..at + PLACEHOLDER.len(), &reference);
        let filtered =
            FilterEngine::new(&[&Summary(summary.as_bytes())]).filter(&bytes[..], output)?;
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
        assert!(candidate(Kind::Logs, text.as_bytes(), "").is_some());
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
