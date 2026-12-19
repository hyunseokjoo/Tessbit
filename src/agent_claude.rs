//! `tessbit init --agent claude` and `tessbit detach --agent claude` (#40, #41).
//!
//! Registers the merged hook path (#186) in Claude Code's user settings:
//! `<tessbit> hook claude` for Bash on PreToolUse and PostToolUse, plus the two
//! allow rules the PreToolUse rewrite needs (`set -o pipefail` and
//! `<tessbit> filter`), without which every rewritten command asks for approval.
//! The settings file is validated first and replaced atomically; every other
//! key and entry is kept verbatim and in order. What was added is recorded in
//! `~/.tessbit/agents/claude.json`, so detach removes exactly those entries.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap};
use serde_json::{Value, json, value::RawValue};
use std::{
    env, fmt, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

// PostToolUse `updatedToolOutput` for built-in tools arrived in 2.1.121.
const MIN_VERSION: [u32; 3] = [2, 1, 121];

/// Where each registered entry lives: (outer key, inner key) of an array.
const SECTIONS: [(&str, &str); 3] = [
    ("hooks", "PreToolUse"),
    ("hooks", "PostToolUse"),
    ("permissions", "allow"),
];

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

/// The entries this binary registers, one per section in `SECTIONS` order
/// (allow has two).
fn entries(exe: &Path) -> Result<[(usize, Value); 4]> {
    let exe = crate::hook_claude::shell_path(exe).ok_or("tessbit path is not UTF-8")?;
    let hook = json!({
        "matcher": "Bash",
        "hooks": [{"type": "command", "command": format!("{exe} hook claude")}]
    });
    Ok([
        (0, hook.clone()),
        (1, hook),
        (2, json!("Bash(set -o pipefail)")),
        (2, json!(format!("Bash({exe} filter:*)"))),
    ])
}

pub fn settings_path(home: &Path) -> PathBuf {
    env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".claude"), PathBuf::from)
        .join("settings.json")
}

fn record_path(home: &Path) -> PathBuf {
    home.join(".tessbit/agents/claude.json")
}

/// Entries tessbit added: the settings file, the `SECTIONS` index and the value.
type Record = Vec<(PathBuf, usize, Value)>;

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
    let temp = dir.join(format!(".settings.json.tessbit-{}", std::process::id()));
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
fn serialize(root: &Ordered) -> Result<Vec<u8>> {
    let mut out = String::from("{");
    for (index, (key, value)) in root.0.iter().enumerate() {
        let text = if SECTIONS.iter().any(|(outer, _)| outer == key) {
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

pub fn check_version(claude: &str) -> Result<()> {
    let output = Command::new(claude)
        .arg("--version")
        .output()
        .map_err(|_| "Claude Code (`claude`) was not found on PATH")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version: Vec<u32> = text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .split('.')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| format!("unrecognized Claude Code version {:?}", text.trim()))?;
    if version.len() != 3 || version[..] < MIN_VERSION[..] {
        return Err(format!(
            "Claude Code {} is not supported; 2.1.121 or newer is required",
            text.trim()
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
/// Call `check_version` first.
pub fn register(home: &Path, exe: &Path) -> Result<Registered> {
    let path = settings_path(home);
    let mut root = read_settings(&path)?;
    let mut added = Vec::new();
    for (section, entry) in entries(exe)? {
        let mut items = array(&root, SECTIONS[section])?;
        if !items.iter().any(|item| same(item, &entry)) {
            items.push(raw(&entry)?);
            set_array(&mut root, SECTIONS[section], &items)?;
            added.push((path.clone(), section, entry));
        }
    }
    if added.is_empty() {
        return Ok(Registered::Already(path));
    }
    let record = record_path(home);
    let mut recorded = read_record(&record)?;
    let bytes = serialize(&root)?;
    // Settings first: an entry is recorded only once it is really in the file,
    // so detach can never remove something the user added themselves.
    write_atomically(&path, &bytes)?;
    for entry in added {
        if !recorded.contains(&entry) {
            recorded.push(entry);
        }
    }
    fs::create_dir_all(record.parent().ok_or("record path has no parent")?)?;
    fs::write(&record, serde_json::to_vec(&recorded)?)?;
    Ok(Registered::Added(path))
}

pub struct Detached {
    pub removed: usize,
    /// Recorded entries no longer present verbatim (edited or already removed).
    pub kept: usize,
}

/// Remove exactly the recorded entries that are still present unchanged, in
/// the settings file each was added to.
pub fn detach(home: &Path) -> Result<Detached> {
    let record = record_path(home);
    let recorded = read_record(&record)?;
    let mut paths: Vec<&PathBuf> = recorded.iter().map(|(path, _, _)| path).collect();
    paths.sort();
    paths.dedup();
    let mut removed = 0;
    for path in paths {
        let mut root = read_settings(path)?;
        let before = removed;
        for (_, section, entry) in recorded.iter().filter(|(p, _, _)| p == path) {
            let section = *SECTIONS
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
            write_atomically(path, &serialize(&root)?)?;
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
