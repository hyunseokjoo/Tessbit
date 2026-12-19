//! Explicit summaries for a human or agent. The full input must be recoverable.
mod cargo;
mod gh;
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
            "git-log" => Some(Self::GitLog),
            "git-show" => Some(Self::GitShow),
            "jest" => Some(Self::Jest),
            _ => None,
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
            Self::GitLog => git_log::summarize(text),
            Self::GitShow => git_show::summarize(text),
            Self::Jest => jest::summarize(text),
        }
    }
}

fn candidate(kind: Kind, bytes: &[u8], file: &OsStr) -> Option<String> {
    let path = file.to_str()?;
    // The displayed command must be safe to paste without shell expansion.
    if path.is_empty()
        || path.starts_with('-')
        || !path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c))
    {
        return None;
    }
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
    output.push_str(&format!("[{omitted} omitted | cat -- {path}]\n"));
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
    // The umask may strip read access; the printed `cat` must work.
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
    if let Some(shorter) = candidate(kind, &bytes, file)
        && save(file, &bytes).is_ok()
    {
        return output.write_all(shorter.as_bytes());
    }
    output.write_all(&bytes)
}
