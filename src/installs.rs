use crate::hooks::install::Agent;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMMIT: &str = env!("TESSBIT_COMMIT");

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Hook {
    pub store: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Entry {
    pub at: i64,
    pub event: String,
    pub version: String,
    pub commit: String,
    pub claude: Option<Hook>,
    pub codex: Option<Hook>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl Entry {
    pub fn hook(&self, agent: Agent) -> Option<Hook> {
        match agent {
            Agent::Claude => self.claude,
            Agent::Codex => self.codex,
        }
    }

    fn set(&mut self, agent: Agent, hook: Option<Hook>) {
        match agent {
            Agent::Claude => self.claude = hook,
            Agent::Codex => self.codex = hook,
        }
    }

    fn same_state(&self, other: &Self) -> bool {
        (&self.version, &self.commit, self.claude, self.codex)
            == (&other.version, &other.commit, other.claude, other.codex)
    }
}

fn path(home: &Path) -> PathBuf {
    home.join(".tessbit/installs.jsonl")
}

pub fn read(home: &Path) -> Vec<Entry> {
    fs::read_to_string(path(home))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn next(home: &Path, event: String, at: i64) -> (Entry, Entry) {
    let last = read(home).pop().unwrap_or_default();
    let entry = Entry {
        at,
        event,
        version: VERSION.to_owned(),
        commit: COMMIT.to_owned(),
        scope: None,
        ..last.clone()
    };
    (last, entry)
}

fn append(home: &Path, entry: &Entry) -> io::Result<()> {
    let path = path(home);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(&line)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

fn update(
    home: &Path,
    agent: Agent,
    event: &str,
    at: i64,
    hook: impl FnOnce(Option<Hook>) -> Option<Hook>,
) -> io::Result<()> {
    let (last, mut entry) = next(home, format!("{event} {}", agent.name()), at);
    entry.set(agent, hook(entry.hook(agent)));
    if entry.same_state(&last) {
        return Ok(());
    }
    append(home, &entry)
}

pub fn hook_changed(home: &Path, agent: Agent, hook: Option<Hook>, event: &str) -> io::Result<()> {
    update(home, agent, event, now(), |_| hook)
}

pub fn hook_ran(home: &Path, agent: Agent, store: bool) -> io::Result<()> {
    if !home.join(".tessbit").is_dir() {
        return Ok(());
    }
    hook_ran_at(home, agent, store, now())
}

fn hook_ran_at(home: &Path, agent: Agent, store: bool, at: i64) -> io::Result<()> {
    update(home, agent, "hook", at, |seen| {
        seen.or(Some(Hook { store }))
    })
}

pub fn bit_changed(home: &Path, scope: &str, name: &str, enabled: bool) -> io::Result<()> {
    let action = if enabled { "enable" } else { "disable" };
    let (_, mut entry) = next(home, format!("bit {action} {name}"), now());
    entry.scope = Some(scope.to_owned());
    append(home, &entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tessbit-installs-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn events(&self) -> Vec<String> {
            read(&self.0).into_iter().map(|e| e.event).collect()
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn hook_runs_record_only_new_binaries_and_first_sightings() {
        let home = Home::new("ran");
        hook_ran_at(&home.0, Agent::Claude, true, 10).unwrap();
        hook_ran_at(&home.0, Agent::Claude, true, 11).unwrap();
        hook_ran_at(&home.0, Agent::Claude, false, 12).unwrap();
        hook_ran_at(&home.0, Agent::Codex, false, 13).unwrap();
        hook_ran_at(&home.0, Agent::Codex, true, 14).unwrap();
        assert_eq!(home.events(), ["hook claude", "hook codex"]);
        let last = read(&home.0).pop().unwrap();
        assert_eq!(
            (last.at, last.claude, last.codex),
            (13, Some(Hook { store: true }), Some(Hook { store: false }))
        );

        let mut entries = read(&home.0);
        entries[1].commit = "older".into();
        let lines: String = entries
            .iter()
            .map(|e| serde_json::to_string(e).unwrap() + "\n")
            .collect();
        fs::write(path(&home.0), lines + "not json\n").unwrap();
        hook_ran_at(&home.0, Agent::Codex, true, 20).unwrap();
        let last = read(&home.0).pop().unwrap();
        assert_eq!((last.at, last.commit.as_str()), (20, COMMIT));
        assert_eq!(last.codex, Some(Hook { store: false }));
    }

    #[test]
    fn registration_changes_are_recorded_once_and_bits_always() {
        let home = Home::new("changed");
        let store = Some(Hook { store: true });
        hook_changed(&home.0, Agent::Claude, None, "detach").unwrap();
        hook_changed(&home.0, Agent::Claude, None, "detach").unwrap();
        hook_changed(&home.0, Agent::Claude, store, "init").unwrap();
        hook_changed(&home.0, Agent::Claude, store, "init").unwrap();
        bit_changed(&home.0, "scope-1", "compression.logs", false).unwrap();
        hook_changed(&home.0, Agent::Claude, None, "detach").unwrap();
        assert_eq!(
            home.events(),
            [
                "detach claude",
                "init claude",
                "bit disable compression.logs",
                "detach claude"
            ]
        );
        let entries = read(&home.0);
        assert_eq!(entries[2].scope.as_deref(), Some("scope-1"));
        assert_eq!(entries[2].claude, store);
        assert_eq!(
            (entries[3].claude, entries[3].scope.as_deref()),
            (None, None)
        );
    }
}
