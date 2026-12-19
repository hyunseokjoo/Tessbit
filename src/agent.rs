//! `tessbit init --agent <agent>` and `tessbit detach --agent <agent>`.
//!
//! Claude Code (#40, #41): the merged hook path (#186) in the user settings,
//! `<tessbit> hook claude` for Bash on PreToolUse and PostToolUse, plus the two
//! allow rules the PreToolUse rewrite needs (`set -o pipefail` and
//! `<tessbit> filter`), without which every rewritten command asks for approval.
//!
//! Codex (#19, #20): `<tessbit> hook codex` (#18) for Bash on PreToolUse in
//! `$CODEX_HOME/hooks.json`. Codex runs a new user hook only after the user
//! trusts it in `/hooks`; tessbit never approves it on their behalf.
//!
//! The settings file is validated first and replaced atomically; every other
//! key and entry is kept verbatim and in order. What was added is recorded in
//! `~/.tessbit/agents/<agent>.json`, so detach removes exactly those entries.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap};
use serde_json::{Value, json, value::RawValue};
use std::{
    env, fmt, fs,
    io::Write,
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

    fn name(self) -> &'static str {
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
            // PostToolUse `updatedToolOutput` for built-in tools arrived in 2.1.121.
            Self::Claude => [2, 1, 121],
            // ponytail: the oldest release the #18 rewrite was checked against.
            Self::Codex => [0, 179, 0],
        }
    }

    /// Where each registered entry lives: (outer key, inner key) of an array.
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

    /// The entries this binary registers, as (`sections` index, value).
    fn entries(self, exe: &Path) -> Result<Vec<(usize, Value)>> {
        let exe = crate::hook_claude::shell_path(exe).ok_or("tessbit path is not UTF-8")?;
        let hook = json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": format!("{exe} hook {}", self.name())}]
        });
        Ok(match self {
            Self::Claude => vec![
                (0, hook.clone()),
                (1, hook),
                (2, json!("Bash(set -o pipefail)")),
                (2, json!(format!("Bash({exe} filter:*)"))),
            ],
            Self::Codex => vec![(0, hook)],
        })
    }

    /// The settings file, with its directory made absolute and canonical so
    /// the recorded path names the same file from any working directory.
    fn settings_path(self, home: &Path) -> Result<PathBuf> {
        let (var, dir, file) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude", "settings.json"),
            Self::Codex => ("CODEX_HOME", ".codex", "hooks.json"),
        };
        let configured = env::var_os(var).filter(|dir| !dir.is_empty());
        // Codex refuses a CODEX_HOME that does not exist; do not create one.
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

/// A JSON object whose keys keep their order and whose values stay verbatim.
#[derive(Default)]
struct Ordered(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Ordered;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with unique keys")
            }
            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Ordered, A::Error> {
                let mut fields: Vec<(String, Box<RawValue>)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    if fields.iter().any(|(k, _)| *k == key) {
                        return Err(de::Error::custom(format!("duplicate key {key:?}")));
                    }
                    fields.push((key, value));
                }
                Ok(Ordered(fields))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

impl Serialize for Ordered {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl Ordered {
    fn get(&self, key: &str) -> Option<&RawValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| &**v)
    }

    fn set(&mut self, key: &str, value: Box<RawValue>) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    fn remove(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key);
    }

    fn object(&self, key: &str) -> Result<Ordered> {
        self.get(key).map_or(Ok(Ordered::default()), |raw| {
            serde_json::from_str(raw.get()).map_err(|_| format!("`{key}` is not an object").into())
        })
    }
}

fn raw(value: &impl Serialize) -> Result<Box<RawValue>> {
    Ok(serde_json::value::to_raw_value(value)?)
}

/// The array at `outer.inner`, empty when absent; an error for any other shape.
fn array(root: &Ordered, (outer, inner): (&str, &str)) -> Result<Vec<Box<RawValue>>> {
    root.object(outer)?
        .get(inner)
        .map_or(Ok(Vec::new()), |raw| {
            serde_json::from_str(raw.get())
                .map_err(|_| format!("`{outer}.{inner}` is not an array").into())
        })
}

/// Write `items` back to `outer.inner`, dropping the key (and an emptied outer
/// object) when nothing is left.
fn set_array(
    root: &mut Ordered,
    (outer, inner): (&str, &str),
    items: &[Box<RawValue>],
) -> Result<()> {
    let mut object = root.object(outer)?;
    if items.is_empty() {
        object.remove(inner);
    } else {
        object.set(inner, raw(&items)?);
    }
    if object.0.is_empty() {
        root.remove(outer);
    } else {
        root.set(outer, raw(&object)?);
    }
    Ok(())
}

fn same(raw: &RawValue, value: &Value) -> bool {
    serde_json::from_str::<Value>(raw.get()).is_ok_and(|parsed| parsed == *value)
}

/// Entries tessbit added: the settings file, the `sections` index and the value.
type Record = Vec<(PathBuf, usize, Value)>;

/// `path` with its directory resolved (absolute, symlinks followed) when it
/// exists; the file name itself is kept so a symlinked settings file stays one.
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

fn read_settings(path: &Path) -> Result<Ordered> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|err| format!("{} is not a JSON object: {err}", path.display()).into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Ordered::default()),
        Err(err) => Err(err.into()),
    }
}

/// Replace `path` with `bytes` by renaming a sibling temporary file created
/// with the original's mode (0600 for a new file), following a symlink.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let dir = path.parent().ok_or("settings path has no parent")?;
    fs::create_dir_all(dir)?;
    let name = path.file_name().ok_or("settings path has no file name")?;
    let temp = dir.join(format!(
        ".{}.tessbit-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mode = fs::metadata(&path).map_or(0o600, |m| m.permissions().mode() & 0o7777);
            options.mode(mode);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Re-indent valid JSON text by two spaces per level, keeping every token
/// (key order, number spelling, string escapes) exactly as written.
fn reindent(json: &str, depth: usize) -> String {
    let mut out = String::new();
    let mut depth = depth;
    let mut chars = json.chars().peekable();
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                out.push(c);
                while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                    chars.next();
                }
                if matches!(chars.peek(), Some('}' | ']')) {
                    out.extend(chars.next());
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth -= 1;
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

/// Two-space indented JSON. The sections tessbit edits are re-indented; every
/// other value is written exactly as it was read.
fn serialize(root: &Ordered, sections: &[(&str, &str)]) -> Result<Vec<u8>> {
    let mut out = String::from("{");
    for (index, (key, value)) in root.0.iter().enumerate() {
        let text = if sections.iter().any(|(outer, _)| outer == key) {
            reindent(value.get(), 1)
        } else {
            value.get().to_owned()
        };
        out += if index == 0 { "\n  " } else { ",\n  " };
        out += &serde_json::to_string(key)?;
        out += ": ";
        out += &text;
    }
    out += if root.0.is_empty() { "}\n" } else { "\n}\n" };
    Ok(out.into_bytes())
}

/// Fail unless the agent's CLI on PATH reports a supported `X.Y.Z` version.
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
    // `2.1.121 (Claude Code)`, `codex-cli 0.179.0`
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

/// Add the missing entries; entries already present are left as they are.
/// Entries a registration from another tessbit path (a reinstall, a dev build)
/// recorded in this file are replaced in place while still unchanged, so a
/// moved or deleted binary leaves no hook behind and the user's other hooks
/// keep their positions (Codex keys hook trust by position). Call
/// `check_version` first.
pub fn register(agent: Agent, home: &Path, exe: &Path) -> Result<Registered> {
    let sections = agent.sections();
    let path = agent.settings_path(home)?;
    let mut root = read_settings(&path)?;
    let record = agent.record_path(home);
    let mut recorded = read_record(&record)?;
    let current = agent.entries(exe)?;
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
    if !changed {
        return Ok(Registered::Already(path));
    }
    let bytes = serialize(&root, sections)?;
    // Settings first: an entry is recorded only once it is really in the file,
    // so detach can never remove something the user added themselves.
    write_atomically(&path, &bytes)?;
    recorded.retain(|entry| !stale(entry));
    for entry in added {
        if !recorded.contains(&entry) {
            recorded.push(entry);
        }
    }
    write_atomically(&record, &serde_json::to_vec(&recorded)?)?;
    Ok(Registered::Added(path))
}

pub struct Detached {
    pub removed: usize,
    /// Recorded entries no longer present verbatim (edited or already removed).
    pub kept: usize,
}

/// Remove exactly the recorded entries that are still present unchanged, in
/// the settings file each was added to.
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

#[cfg(test)]
mod tests {
    #[test]
    fn reindent_keeps_every_token() {
        let input = r#"{"b":[1e2,{},[],"a\"},:[x"],"a":{"z":null}}"#;
        let output = super::reindent(input, 0);
        assert_eq!(
            output,
            "{\n  \"b\": [\n    1e2,\n    {},\n    [],\n    \"a\\\"},:[x\"\n  ],\n  \"a\": {\n    \"z\": null\n  }\n}"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&output).unwrap(),
            serde_json::from_str::<serde_json::Value>(input).unwrap()
        );
    }
}
