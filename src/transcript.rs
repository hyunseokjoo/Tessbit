use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::{
    collections::{HashMap, HashSet},
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use tessbit::MAX_INPUT;

pub fn visible(session: &str, transcript: Option<&Path>) -> Vec<String> {
    let text = |path: &Path| tail(path).unwrap_or_default();
    match (session.split_once(':'), transcript) {
        (Some(("claude", _)), Some(path)) => claude(&text(path)),
        (Some(("codex", id)), _) => match rollout(id) {
            Some(path) => codex(&text(&path)),
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn tail(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(MAX_INPUT);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(MAX_INPUT).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn claude(text: &str) -> Vec<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry<'a> {
        uuid: String,
        parent_uuid: Option<String>,
        #[serde(borrow)]
        message: Option<&'a RawValue>,
    }
    let entries: Vec<Entry> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let mut parents: HashMap<&str, Option<&str>> = entries
        .iter()
        .map(|entry| (entry.uuid.as_str(), entry.parent_uuid.as_deref()))
        .collect();
    let mut chain = HashSet::new();
    let mut at = entries.last().map(|entry| entry.uuid.as_str());
    while let Some((uuid, parent)) = at.and_then(|uuid| parents.remove_entry(uuid)) {
        chain.insert(uuid);
        at = parent;
    }
    entries
        .iter()
        .filter(|entry| {
            let parent = entry.parent_uuid.as_deref().unwrap_or(&entry.uuid);
            chain.contains(entry.uuid.as_str()) || chain.contains(parent)
        })
        .filter_map(|entry| serde_json::from_str::<Value>(entry.message?.get()).ok())
        .flat_map(|message| {
            let blocks = message["content"].as_array().cloned().unwrap_or_default();
            blocks
                .iter()
                .filter(|block| block["type"] == "tool_result")
                .flat_map(|block| texts(&block["content"]))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn codex(text: &str) -> Vec<String> {
    let mut results = Vec::new();
    for entry in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(entry) else {
            continue;
        };
        let payload = &entry["payload"];
        match (entry["type"].as_str(), payload["type"].as_str()) {
            (Some("compacted"), _) | (_, Some("context_compacted" | "thread_rolled_back")) => {
                results.clear()
            }
            (_, Some("function_call_output" | "custom_tool_call_output")) => {
                results.extend(texts(&payload["output"]))
            }
            _ => {}
        }
    }
    results
}

fn texts(content: &Value) -> Vec<String> {
    match content {
        Value::String(text) => vec![text.clone()],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| Some(part["text"].as_str()?.to_owned()))
            .collect(),
        _ => Vec::new(),
    }
}

fn rollout(session: &str) -> Option<PathBuf> {
    let home = match env::var_os("CODEX_HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from(env::var_os("HOME")?).join(".codex"),
    };
    let suffix = format!("-{}.jsonl", session.rsplit('/').next()?);
    find(&home.join("sessions"), &suffix, 3)
}

fn find(dir: &Path, suffix: &str, depth: usize) -> Option<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    if depth == 0 {
        return paths
            .into_iter()
            .find(|path| path.to_str().is_some_and(|path| path.ends_with(suffix)));
    }
    paths.sort_unstable();
    paths
        .iter()
        .rev()
        .find_map(|path| find(path, suffix, depth - 1))
}
