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
    match (session.split_once(':'), transcript) {
        (Some(("claude", _)), Some(path)) => {
            let (text, _) = tail(path, u64::MAX, MAX_INPUT).unwrap_or_default();
            claude(&text)
        }
        (Some(("codex", id)), _) => codex(&rollout(id).unwrap_or_default()),
        _ => Vec::new(),
    }
}

fn tail(path: &Path, end: u64, budget: u64) -> Option<(String, bool)> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let end = end.min(metadata.len());
    let start = end.saturating_sub(budget);
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(end - start).read_to_end(&mut bytes).ok()?;
    Some((String::from_utf8_lossy(&bytes).into_owned(), start == 0))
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
    #[derive(Deserialize)]
    struct Message {
        id: Option<String>,
        #[serde(default)]
        content: Value,
    }
    struct Outputs<'a> {
        call: Option<&'a String>,
        texts: Vec<String>,
        in_chain: bool,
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
    let messages: HashMap<&str, Message> = entries
        .iter()
        .filter_map(|entry| {
            let message = serde_json::from_str(entry.message?.get()).ok()?;
            Some((entry.uuid.as_str(), message))
        })
        .collect();
    let outputs: Vec<Outputs> = entries
        .iter()
        .filter_map(|entry| {
            let blocks = messages.get(entry.uuid.as_str())?.content.as_array()?;
            let mut results = blocks
                .iter()
                .filter(|block| block["type"] == "tool_result")
                .peekable();
            results.peek()?;
            let parent = entry.parent_uuid.as_deref();
            Some(Outputs {
                call: parent.and_then(|uuid| messages.get(uuid)?.id.as_ref()),
                texts: results.flat_map(|block| texts(&block["content"])).collect(),
                in_chain: chain.contains(entry.uuid.as_str()),
            })
        })
        .collect();
    let answered: HashSet<&String> = outputs
        .iter()
        .filter(|output| output.in_chain)
        .filter_map(|output| output.call)
        .collect();
    let seen = |output: &Outputs| {
        output.in_chain || output.call.is_some_and(|call| answered.contains(call))
    };
    outputs
        .iter()
        .filter(|output| seen(output))
        .flat_map(|output| output.texts.clone())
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

fn rollout(session: &str) -> Option<String> {
    let id = session.rsplit('/').next().filter(|id| uuid(id))?;
    let home = match env::var_os("CODEX_HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from(env::var_os("HOME")?).join(".codex"),
    };
    let mut files = HashMap::new();
    segments(&home.join("sessions"), id, 3, &mut files);
    let newest = files
        .keys()
        .max_by_key(|segment| (*segment != id, *segment));
    let mut next = newest.cloned().map(|segment| (segment, u64::MAX));
    let mut budget = MAX_INPUT;
    let mut parts = Vec::new();
    while let Some(path) = next.as_ref().and_then(|(segment, _)| files.remove(segment)) {
        let (_, end) = next.take()?;
        let Some((text, whole)) = tail(&path, end, budget) else {
            break;
        };
        budget -= (text.len() as u64).min(budget);
        next = whole.then(|| earlier(&text)).flatten();
        parts.push(text);
    }
    parts.reverse();
    Some(parts.join("\n"))
}

fn earlier(text: &str) -> Option<(String, u64)> {
    let meta: Value = serde_json::from_str(text.lines().next()?).ok()?;
    let base = &meta["payload"]["history_base"];
    let segment = base["thread_id"].as_str()?.to_owned();
    Some((segment, base["end_byte_offset"].as_u64()?))
}

fn segments(dir: &Path, id: &str, depth: usize, files: &mut HashMap<String, PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if depth > 0 {
            segments(&entry.path(), id, depth - 1, files);
        } else if let Some(segment) = entry
            .file_name()
            .to_str()
            .and_then(|name| segment(name, id))
        {
            files.insert(segment.to_owned(), entry.path());
        }
    }
}

fn segment<'a>(name: &'a str, id: &str) -> Option<&'a str> {
    let ids = name
        .strip_prefix("rollout-")?
        .strip_suffix(".jsonl")?
        .get("2026-12-23T11-00-00".len()..)?
        .strip_prefix('-')?;
    let (thread, segment) = ids.split_once('_').unwrap_or((ids, ids));
    (thread == id && uuid(segment)).then_some(segment)
}

fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}
