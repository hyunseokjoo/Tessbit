mod settings;

use serde_json::{Value, json, value::RawValue};
use settings::{array, raw, read_settings, same, serialize, set_array, write_atomically};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    fn min_version(self) -> [u32; 3] {
        match self {
            Self::Claude => [2, 1, 121],
            Self::Codex => [0, 179, 0],
        }
    }

    fn sections(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Claude => &[
                ("hooks", "PreToolUse"),
                ("hooks", "PostToolUse"),
                ("permissions", "allow"),
            ],
            Self::Codex => &[("hooks", "PreToolUse")],
        }
    }

    fn entries(self, exe: &Path, store: bool) -> Result<Vec<(usize, Value)>> {
        let exe = super::shared::shell_path(exe).ok_or("tessbit path is not UTF-8")?;
        let flag = if store { " --store" } else { "" };
        let hook = json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": format!("{exe} hook {}{flag}", self.name())}]
        });
        Ok(match self {
            Self::Claude => {
                let mut entries = vec![
                    (0, hook.clone()),
                    (1, hook),
                    (2, json!("Bash(set -o pipefail)")),
                    (2, json!(format!("Bash({exe} filter:*)"))),
                ];
                if store {
                    entries.push((2, json!(format!("Bash({exe} summarize --store:*)"))));
                    entries.push((2, json!("Bash(tessbit recall:*)")));
                }
                entries
            }
            Self::Codex => vec![(0, hook)],
        })
    }

    fn settings_path(self, home: &Path) -> Result<PathBuf> {
        let (var, dir, file) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude", "settings.json"),
            Self::Codex => ("CODEX_HOME", ".codex", "hooks.json"),
        };
        let configured = env::var_os(var).filter(|dir| !dir.is_empty());
        if self == Self::Codex
            && let Some(dir) = &configured
            && !Path::new(dir).is_dir()
        {
            return Err(format!("CODEX_HOME {} is not a directory", dir.display()).into());
        }
        Ok(canonical(
            &configured
                .map_or_else(|| home.join(dir), PathBuf::from)
                .join(file),
        ))
    }

    fn record_path(self, home: &Path) -> PathBuf {
        home.join(format!(".tessbit/agents/{}.json", self.name()))
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

type Record = Vec<(PathBuf, usize, Value)>;

fn canonical(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => fs::canonicalize(dir).map_or(path.clone(), |dir| dir.join(name)),
        _ => path,
    }
}

fn read_record(path: &Path) -> Result<Record> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)
            .map_err(|_| format!("{} is not a tessbit registration record", path.display()))?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err.into()),
    }
}

pub fn check_version(agent: Agent) -> Result<()> {
    let output = Command::new(agent.name())
        .arg("--version")
        .output()
        .map_err(|_| {
            format!(
                "{} (`{}`) was not found on PATH",
                agent.label(),
                agent.name()
            )
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text
        .split_whitespace()
        .find_map(|word| {
            let word = word.split(['-', '+']).next()?;
            let parts: Vec<u32> = word
                .split('.')
                .map(str::parse)
                .collect::<std::result::Result<_, _>>()
                .ok()?;
            (parts.len() == 3).then_some(parts)
        })
        .ok_or_else(|| format!("unrecognized {} version {:?}", agent.label(), text.trim()))?;
    let min = agent.min_version();
    if version[..] < min[..] {
        return Err(format!(
            "{} {} is not supported; {}.{}.{} or newer is required",
            agent.label(),
            text.trim(),
            min[0],
            min[1],
            min[2]
        )
        .into());
    }
    Ok(())
}

pub enum Registered {
    Added(PathBuf),
    Already(PathBuf),
}

pub fn register(agent: Agent, home: &Path, exe: &Path, store: bool) -> Result<Registered> {
    let sections = agent.sections();
    let path = agent.settings_path(home)?;
    let mut root = read_settings(&path)?;
    let record = agent.record_path(home);
    let mut recorded = read_record(&record)?;
    let current = agent.entries(exe, store)?;
    let stale = |(file, section, entry): &(PathBuf, usize, Value)| {
        canonical(file) == path && !current.iter().any(|(s, e)| s == section && e == entry)
    };
    let mut changed = false;
    let mut added = Vec::new();
    for (index, &section) in sections.iter().enumerate() {
        let mut items: Vec<Option<Box<RawValue>>> =
            array(&root, section)?.into_iter().map(Some).collect();
        let mut free = Vec::new();
        let mut edited = false;
        for (_, _, entry) in recorded.iter().filter(|r| r.1 == index && stale(r)) {
            let found = items
                .iter()
                .position(|item| item.as_deref().is_some_and(|item| same(item, entry)));
            if let Some(position) = found {
                items[position] = None;
                free.push(position);
            }
        }
        edited |= !free.is_empty();
        free.reverse();
        for (_, entry) in current.iter().filter(|(s, _)| *s == index) {
            if items.iter().flatten().any(|item| same(item, entry)) {
                continue;
            }
            let value = Some(raw(entry)?);
            match free.pop() {
                Some(position) => items[position] = value,
                None => items.push(value),
            }
            added.push((path.clone(), index, entry.clone()));
            edited = true;
        }
        if edited {
            changed = true;
            set_array(
                &mut root,
                section,
                &items.into_iter().flatten().collect::<Vec<_>>(),
            )?;
        }
    }
    if changed {
        let bytes = serialize(&root, sections)?;
        let mut claimed = recorded.clone();
        for entry in added {
            if !claimed.contains(&entry) {
                claimed.push(entry);
            }
        }
        write_atomically(&record, &serde_json::to_vec(&claimed)?)?;
        if let Err(err) = write_atomically(&path, &bytes) {
            let _ = if recorded.is_empty() {
                fs::remove_file(&record).map_err(Into::into)
            } else {
                write_atomically(&record, &serde_json::to_vec(&recorded)?)
            };
            return Err(err);
        }
        recorded = claimed;
    }
    let before = recorded.len();
    recorded.retain(|entry| !stale(entry));
    if recorded.len() < before {
        write_atomically(&record, &serde_json::to_vec(&recorded)?)?;
    }
    Ok(if changed {
        Registered::Added(path)
    } else {
        Registered::Already(path)
    })
}

pub struct Detached {
    pub removed: usize,
    pub kept: usize,
}

pub fn detach(agent: Agent, home: &Path) -> Result<Detached> {
    let sections = agent.sections();
    let record = agent.record_path(home);
    let recorded = read_record(&record)?;
    let mut paths: Vec<&PathBuf> = recorded.iter().map(|(path, _, _)| path).collect();
    paths.sort();
    paths.dedup();
    let mut removed = 0;
    for path in paths {
        let mut root = read_settings(path)?;
        let before = removed;
        for (_, section, entry) in recorded.iter().filter(|(p, _, _)| p == path) {
            let section = *sections
                .get(*section)
                .ok_or("corrupt registration record")?;
            let mut items = array(&root, section)?;
            if let Some(index) = items.iter().position(|item| same(item, entry)) {
                items.remove(index);
                set_array(&mut root, section, &items)?;
                removed += 1;
            }
        }
        if removed > before {
            write_atomically(path, &serialize(&root, sections)?)?;
        }
    }
    if !recorded.is_empty() {
        fs::remove_file(&record)?;
    }
    Ok(Detached {
        removed,
        kept: recorded.len() - removed,
    })
}
