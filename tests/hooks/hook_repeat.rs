#![cfg(unix)]

use futures_executor::block_on;
use serde_json::{Value, json};
use sqlx_core::{connection::ConnectOptions, query::query, query_scalar::query_scalar};
use sqlx_sqlite::SqliteConnectOptions;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-hook-repeat-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        for dir in ["home", "project"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let sandbox = Self(root.canonicalize().unwrap());
        assert!(sandbox.tessbit(&["init"], b"").status.success());
        sandbox
    }

    fn project(&self) -> PathBuf {
        self.0.join("project")
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", self.0.join("home"))
            .env("CLAUDE_CONFIG_DIR", self.0.join("home/.claude"))
            .env("CODEX_HOME", self.0.join("home/.codex"))
            .env("PATH", "/usr/bin:/bin")
            .current_dir(self.project());
        command
    }

    fn tessbit(&self, args: &[&str], input: &[u8]) -> Output {
        let mut child = self
            .command(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn write(&self, lines: &[String]) {
        fs::write(self.project().join("F"), lines.concat()).unwrap();
    }

    fn run(&self, session: Option<&str>, command: &str) -> (Vec<u8>, Vec<u8>) {
        let original = self.command("/bin/bash").args(["-c", command]).output();
        let original = original.unwrap().stdout;
        let stdout = std::str::from_utf8(&original).unwrap();
        let shown = self.post_event(json!({"session_id": session}), command, stdout);
        let shown = shown.map_or_else(|| original.clone(), String::into_bytes);
        (original, shown)
    }

    fn post(&self, session: &str, command: &str, stdout: &str) -> Option<String> {
        self.post_as(session, None, command, stdout)
    }

    fn post_as(
        &self,
        session: &str,
        agent: Option<&str>,
        command: &str,
        stdout: &str,
    ) -> Option<String> {
        let mut ids = json!({"session_id": session});
        if let Some(agent) = agent {
            ids["agent_id"] = json!(agent);
        }
        self.post_event(ids, command, stdout)
    }

    fn post_event(&self, event: Value, command: &str, stdout: &str) -> Option<String> {
        let replaced = self.hook(&event, command, stdout);
        let sent = match &replaced {
            Some(text) => text.trim_end().to_owned(),
            None if stdout.len() > 30_000 => preview(stdout),
            None => stdout.trim_end().to_owned(),
        };
        self.send(&event, &sent);
        replaced
    }

    fn hook(&self, event: &Value, command: &str, stdout: &str) -> Option<String> {
        let mut event = event.clone();
        event["hook_event_name"] = json!("PostToolUse");
        event["tool_name"] = json!("Bash");
        event["tool_input"] = json!({"command": command});
        event["transcript_path"] = json!(self.transcript(&json!({})));
        event["tool_response"] =
            json!({"stdout": stdout, "stderr": "", "interrupted": false, "isImage": false});
        if stdout.len() > 30_000 {
            event["tool_response"]["stdout"] = json!(&stdout[..30_000]);
            event["tool_response"]["persistedOutputPath"] = json!("/synthetic/output.txt");
        }
        let out = self.tessbit(
            &["hook", "claude", "--store"],
            &serde_json::to_vec(&event).unwrap(),
        );
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        (!out.stdout.is_empty()).then(|| {
            let out: Value = serde_json::from_slice(&out.stdout).unwrap();
            out["hookSpecificOutput"]["updatedToolOutput"]["stdout"]
                .as_str()
                .unwrap()
                .to_owned()
        })
    }

    fn transcript(&self, event: &Value) -> PathBuf {
        let dir = self.0.join("home/.claude/projects/p");
        match event["agent_id"].as_str() {
            Some(agent) => dir.join(format!("s/subagents/agent-{agent}.jsonl")),
            None => dir.join("s.jsonl"),
        }
    }

    fn send(&self, event: &Value, text: &str) {
        let path = self.transcript(event);
        let parent = last_uuid(&path);
        self.send_after(event, parent, text);
    }

    fn send_after(&self, event: &Value, parent: Option<String>, text: &str) {
        let path = self.transcript(event);
        let call = next_id();
        append(
            &path,
            json!({"type": "assistant", "uuid": call, "parentUuid": parent,
                "message": {"role": "assistant", "content": [{"type": "tool_use", "id": call}]}}),
        );
        append(
            &path,
            json!({"type": "user", "uuid": next_id(), "parentUuid": call,
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": call, "content": text}]}}),
        );
    }

    fn codex(&self, id: &str, input: &str) -> String {
        let out = self.tessbit(
            &[
                "filter",
                "--mode",
                "text",
                "--session",
                &format!("codex:{id}"),
            ],
            input.as_bytes(),
        );
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn rollout(&self, id: &str, line: Value) {
        append(&self.rollout_file("2026/12/23", id), line);
    }

    fn rollout_file(&self, day: &str, name: &str) -> PathBuf {
        let day = self.0.join("home/.codex/sessions").join(day);
        day.join(format!("rollout-2026-12-23T11-00-00-{name}.jsonl"))
    }

    fn revert(&self, day: &str, id: &str, from: &Path, segment: &str, end: u64) -> PathBuf {
        let base = from.file_stem().unwrap().to_str().unwrap();
        let path = self.rollout_file(day, &format!("{id}_{segment}"));
        append(
            &path,
            json!({"type": "session_meta", "payload": {"id": id, "history_base": {
                "thread_id": &base[base.len() - 36..], "end_byte_offset": end}}}),
        );
        path
    }

    fn rollout_output(&self, id: &str, text: &str) {
        self.rollout(id, codex_output(text));
    }

    fn recall(&self, output: &[u8]) -> Vec<u8> {
        let text = std::str::from_utf8(output).unwrap();
        let (_, rest) = text.split_once("tessbit recall ").unwrap();
        let reference = &rest[..17];
        let back = self.tessbit(&["recall", reference], b"");
        assert!(back.status.success(), "{back:?}");
        back.stdout
    }

    fn sql(&self, sql: &'static str) -> Vec<Vec<u8>> {
        block_on(async {
            let mut conn = SqliteConnectOptions::new()
                .filename(self.0.join("home/.tessbit/tessbit.db"))
                .connect()
                .await
                .unwrap();
            query_scalar(sql).fetch_all(&mut conn).await.unwrap()
        })
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const CODEX: &str = "01a2a0fa-f596-7d70-bd9e-4ed10ca1e9e4";
const OTHER: &str = "01a2a0fa-ffff-7d70-bd9e-4ed10ca1e9e4";
const SEGMENTS: [&str; 2] = [
    "01a2a0fb-0000-7cc2-9218-e68895ee6014",
    "01a2a0fc-0000-7322-ba71-c61d09e7d90b",
];

fn codex_output(text: &str) -> Value {
    json!({"type": "response_item", "payload": {"type": "function_call_output",
        "call_id": "c", "output": format!("Process exited with code 0\nOutput:\n{text}")}})
}

fn size(path: &Path) -> u64 {
    fs::metadata(path).unwrap().len()
}

fn next_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("u{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn append(path: &Path, line: Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

fn last_uuid(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let last: Value = serde_json::from_str(text.lines().last()?).unwrap();
    Some(last["uuid"].as_str().unwrap().to_owned())
}

fn preview(stdout: &str) -> String {
    format!(
        "<persisted-output>\nPreview (first 2KB):\n{}\n...\n</persisted-output>",
        &stdout[..2_000]
    )
}

fn source(count: usize) -> Vec<String> {
    (1..=count)
        .map(|i| format!("    let value_{i} = compute({i}, \"row {i}\");\n"))
        .collect()
}

fn markers(output: &[u8]) -> Vec<&str> {
    std::str::from_utf8(output)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("[= "))
        .collect()
}

#[test]
fn a_range_read_after_a_full_read_becomes_one_line_that_recalls_its_bytes() {
    let sandbox = Sandbox::new();
    sandbox.write(&source(180));
    let (original, first) = sandbox.run(Some("s1"), "cat F");
    assert_eq!(first, original);
    let (original, second) = sandbox.run(Some("s1"), "sed -n '50,120p' F");
    let line = String::from_utf8(second.clone()).unwrap();
    let reference = line
        .strip_prefix("[= 71 lines shown earlier: cat F, lines 50-120 | tessbit recall ")
        .and_then(|rest| rest.strip_suffix("]\n"))
        .unwrap_or_else(|| panic!("{line}"));
    assert!(
        reference.starts_with("orig_") && reference.len() == 17,
        "{line}"
    );
    assert_eq!(sandbox.recall(&second), original);
    let stats = sandbox.tessbit(&["stats", "--json"], b"");
    let stats: Value = serde_json::from_slice(&stats.stdout).unwrap();
    let repeat = stats["filters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["mode"] == "repeat")
        .unwrap();
    assert_eq!(repeat["calls"], 1);
    assert_eq!(repeat["input_bytes"], original.len());
    assert_eq!(repeat["output_bytes"], second.len());
}

#[test]
fn a_reread_after_an_edit_keeps_changed_lines_and_references_the_rest() {
    let sandbox = Sandbox::new();
    let mut lines = source(200);
    sandbox.write(&lines);
    sandbox.run(Some("s1"), "cat F");
    lines[99] = "    let value_100 = changed();\n".into();
    lines.insert(150, "    inserted();\n".into());
    sandbox.write(&lines);
    let (original, reread) = sandbox.run(Some("s1"), "cat F");
    assert!(reread.len() < original.len());
    let text = String::from_utf8(reread.clone()).unwrap();
    let kept: Vec<&str> = text.lines().filter(|l| !l.starts_with("[= ")).collect();
    assert_eq!(
        kept,
        ["    let value_100 = changed();", "    inserted();"],
        "{text}"
    );
    let found = markers(&reread);
    assert_eq!(found.len(), 3, "{text}");
    assert!(found[0].starts_with("[= 99 lines shown earlier: cat F, lines 1-99 | "));
    assert!(found[1].starts_with("[= 50 lines shown earlier: cat F, lines 101-150 | "));
    assert!(found[2].starts_with("[= 50 lines shown earlier: cat F, lines 151-200 | "));
    assert_eq!(sandbox.recall(&reread), original);
}

#[test]
fn a_byte_identical_reread_becomes_one_line() {
    let sandbox = Sandbox::new();
    sandbox.write(&source(30));
    sandbox.run(Some("s1"), "cat F");
    let (original, again) = sandbox.run(Some("s1"), "cat F");
    assert_eq!(markers(&again).len(), 1);
    assert_eq!(again.iter().filter(|&&b| b == b'\n').count(), 1);
    assert_eq!(sandbox.recall(&again), original);
}

#[test]
fn other_sessions_no_session_old_copies_short_and_blank_overlaps_stay_original() {
    let sandbox = Sandbox::new();
    sandbox.write(&source(60));
    sandbox.run(Some("s1"), "cat F");
    let (original, other) = sandbox.run(Some("s2"), "cat F");
    assert_eq!(other, original);
    let (original, unknown) = sandbox.run(None, "cat F");
    assert_eq!(unknown, original);

    sandbox.write(&source(60));
    sandbox.run(Some("old"), "cat F");
    for i in 0..20 {
        fs::write(sandbox.project().join("G"), format!("unrelated {i}\n")).unwrap();
        sandbox.run(Some("old"), "cat G");
    }
    let (original, aged) = sandbox.run(Some("old"), "cat F");
    assert_eq!(aged, original);

    let (original, recent) = sandbox.run(Some("old"), "cat F");
    assert_eq!(markers(&recent).len(), 1);
    assert_eq!(sandbox.recall(&recent), original);

    let short: Vec<String> = source(11);
    sandbox.write(&short);
    sandbox.run(Some("short"), "cat F");
    let mut framed = vec!["head\n".to_string()];
    framed.extend(short.clone());
    framed.push("tail\n".into());
    sandbox.write(&framed);
    let (original, eleven) = sandbox.run(Some("short"), "cat F");
    assert_eq!(eleven, original);

    let blank: Vec<String> = (0..40).map(|i| " ".repeat(i % 2 + 1) + "\n").collect();
    sandbox.write(&blank);
    sandbox.run(Some("blank"), "cat F");
    let (original, blanks) = sandbox.run(Some("blank"), "cat F");
    assert_eq!(blanks, original);
}

#[test]
fn input_that_already_holds_a_reference_shaped_line_stays_original() {
    let sandbox = Sandbox::new();
    let mut lines = source(40);
    lines.insert(
        20,
        "[= 12 lines shown earlier: cat F, lines 1-12 | tessbit recall orig_0123456789ab]\n".into(),
    );
    sandbox.write(&lines);
    sandbox.run(Some("s1"), "cat F");
    let (original, again) = sandbox.run(Some("s1"), "cat F");
    assert_eq!(again, original);
}

#[test]
fn post_tool_use_references_a_repeat_of_unwrapped_output() {
    let sandbox = Sandbox::new();
    let text = source(40).concat();
    assert_eq!(sandbox.post("p1", "cat a; cat F", &text), None);
    let replaced = sandbox.post("p1", "cat b; cat F", &text).unwrap();
    assert!(
        replaced.starts_with("[= 40 lines shown earlier: cat a; cat F, lines 1-40 | "),
        "{replaced}"
    );
    assert_eq!(sandbox.recall(replaced.as_bytes()), text.as_bytes());
    assert_eq!(sandbox.post("p2", "cat F", &text), None);
    let multi = sandbox.post("p2", "cat F\n  # then more", &text).unwrap();
    assert!(
        multi.starts_with("[= 40 lines shown earlier: cat F, lines 1-40 | "),
        "{multi}"
    );
}

#[test]
fn the_index_keeps_only_window_hashes_and_command_labels() {
    let sandbox = Sandbox::new();
    let secret = "    secret_token = \"do-not-keep-this-anywhere\";\n";
    let mut lines = source(30);
    lines[10] = secret.into();
    sandbox.write(&lines);
    sandbox.run(Some("s1"), "cat F");
    let columns =
        sandbox.sql("SELECT group_concat(name, ',') FROM pragma_table_info('session_output')");
    assert_eq!(columns, [b"id,session_id,command,sha256,windows".to_vec()]);
    let windows = sandbox.sql("SELECT windows FROM session_output");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].len(), (30 - 5) * 8);
    let needle = b"do-not-keep";
    assert!(!windows[0].windows(needle.len()).any(|w| w == needle));
    assert_eq!(
        sandbox.sql("SELECT command FROM session_output"),
        [b"cat F".to_vec()]
    );
    assert!(
        sandbox
            .sql("SELECT reference FROM stored_original")
            .is_empty()
    );
}

#[test]
fn subagents_sharing_the_parent_session_id_do_not_see_each_others_output() {
    let sandbox = Sandbox::new();
    let text = source(40).concat();
    assert_eq!(sandbox.post_as("p", None, "cat a; cat F", &text), None);
    assert_eq!(
        sandbox.post_as("p", Some("a1"), "cat a; cat F", &text),
        None
    );
    assert_eq!(
        sandbox.post_as("p", Some("a2"), "cat a; cat F", &text),
        None
    );
    assert!(
        sandbox
            .post_as("p", Some("a1"), "cat a; cat F", &text)
            .is_some()
    );
    assert!(sandbox.post("p", "cat a; cat F", &text).is_some());
}

#[test]
fn output_larger_than_the_agent_shows_inline_is_neither_indexed_nor_referenced() {
    let sandbox = Sandbox::new();
    let lines = source(800);
    assert!(lines.concat().len() > 30_000);
    sandbox.write(&lines);
    sandbox.run(Some("s1"), "cat F");
    let (original, range) = sandbox.run(Some("s1"), "sed -n '400,520p' F");
    assert_eq!(range, original);
    let (original, again) = sandbox.run(Some("s1"), "cat F");
    assert_eq!(again, original);
}

#[test]
fn a_referenced_output_is_not_itself_a_source_for_later_references() {
    let sandbox = Sandbox::new();
    sandbox.write(&source(200));
    sandbox.run(Some("s1"), "cat F");
    let (_, second) = sandbox.run(Some("s1"), "sed -n '50,120p' F");
    let (_, third) = sandbox.run(Some("s1"), "sed -n '50,120p' F");
    for output in [&second, &third] {
        let found = markers(output);
        assert_eq!(found.len(), 1);
        assert!(
            found[0].starts_with("[= 71 lines shown earlier: cat F, lines 50-120 | "),
            "{found:?}"
        );
    }
}

#[test]
fn a_short_identical_output_stays_original() {
    let sandbox = Sandbox::new();
    sandbox.write(&source(5));
    sandbox.run(Some("s1"), "cat F");
    let (original, again) = sandbox.run(Some("s1"), "cat F");
    assert_eq!(again, original);
}

#[test]
fn a_reference_that_breaks_a_smaller_mode_output_is_not_used() {
    let sandbox = Sandbox::new();
    let paths: Vec<String> = (0..300)
        .map(|i| format!("./src/deep/dir/file_{i:03}.rs\n"))
        .collect();
    let filter = |args: &[&str], input: &[String]| {
        let args = [&["filter", "--mode", "paths"], args].concat();
        sandbox.tessbit(&args, input.concat().as_bytes()).stdout
    };
    let first = filter(&["--session", &format!("codex:{CODEX}")], &paths[100..141]);
    sandbox.rollout_output(CODEX, &paths[100..141].concat());
    sandbox.rollout_output(CODEX, std::str::from_utf8(&first).unwrap());
    let plain = filter(&[], &paths);
    let session = filter(&["--session", &format!("codex:{CODEX}")], &paths);
    assert!(
        session.len() <= plain.len(),
        "{} > {}",
        session.len(),
        plain.len()
    );
}

#[test]
fn a_result_saved_to_a_file_after_the_hook_is_not_called_shown() {
    let sandbox = Sandbox::new();
    let event = json!({"session_id": "s1"});
    let mut lines = source(600);
    lines[299] = "error: disk full\n".into();
    let text = lines.concat();
    assert!(text.len() < 30_000);
    assert_eq!(sandbox.hook(&event, "cat F; cd /", &text), None);
    sandbox.send(&event, &preview(&text));
    let range = lines[199..400].concat();
    assert_eq!(sandbox.post("s1", "sed -n 200,400p F", &range), None);
    let again = sandbox.post("s1", "sed -n 200,400p F", &range).unwrap();
    assert!(again.starts_with("[= 201 lines shown earlier: "), "{again}");
}

#[test]
fn lines_seen_before_a_claude_compaction_are_shown_again() {
    let sandbox = Sandbox::new();
    let text = source(40).concat();
    assert_eq!(sandbox.post("s1", "cat before", &text), None);
    append(
        &sandbox.transcript(&json!({})),
        json!({"type": "system", "subtype": "compact_boundary", "uuid": next_id(),
            "parentUuid": null}),
    );
    assert_eq!(sandbox.post("s1", "cat after", &text), None);
    let again = sandbox.post("s1", "cat again", &text).unwrap();
    assert!(
        again.starts_with("[= 40 lines shown earlier: cat after, lines 1-40 | "),
        "{again}"
    );
    let range = source(40)[10..30].concat();
    let part = sandbox.post("s1", "sed -n 11,30p", &range).unwrap();
    assert!(
        part.starts_with("[= 20 lines shown earlier: cat after, lines 11-30 | "),
        "{part}"
    );
}

#[test]
fn lines_on_a_rewound_branch_are_shown_again_and_parallel_calls_still_count() {
    let sandbox = Sandbox::new();
    let event = json!({"session_id": "s1"});
    let path = sandbox.transcript(&event);
    let text = source(40).concat();
    sandbox.send(&event, "start");
    let fork = last_uuid(&path);
    assert_eq!(sandbox.post("s1", "cat F", &text), None);
    sandbox.send_after(&event, fork, "after the rewind");
    assert_eq!(sandbox.post("s1", "cat F", &text), None);
}

fn parallel(sandbox: &Sandbox, texts: &[String], order: &[usize]) {
    let event = json!({"session_id": "s1"});
    let path = sandbox.transcript(&event);
    let calls: Vec<String> = texts.iter().map(|_| next_id()).collect();
    let mut parent = last_uuid(&path);
    for call in &calls {
        append(
            &path,
            json!({"type": "assistant", "uuid": call, "parentUuid": parent, "message": {
                "id": calls[0], "content": [{"type": "tool_use", "id": call}]}}),
        );
        parent = Some(call.clone());
    }
    for &at in order {
        append(
            &path,
            json!({"type": "user", "uuid": next_id(), "parentUuid": calls[at], "message": {
                "content": [{"type": "tool_result", "content": [
                    {"type": "text", "text": texts[at].trim_end()}]}]}}),
        );
    }
}

fn blocks() -> Vec<String> {
    let lines = source(120);
    lines.chunks(40).map(|chunk| chunk.concat()).collect()
}

#[test]
fn every_result_of_parallel_calls_folds_whichever_call_ends_last() {
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
        let sandbox = Sandbox::new();
        let event = json!({"session_id": "s1"});
        let texts = blocks();
        for text in &texts {
            assert_eq!(sandbox.hook(&event, "cat F", text), None);
        }
        parallel(&sandbox, &texts, &order);
        sandbox.send(&event, "next");
        for text in &texts {
            let again = sandbox.post("s1", "cat F", text);
            assert!(
                again.is_some_and(|text| text.starts_with("[= 40 lines")),
                "{order:?}"
            );
        }
    }
}

#[test]
fn parallel_results_on_a_rewound_branch_are_shown_again() {
    for at_call in [false, true] {
        let sandbox = Sandbox::new();
        let event = json!({"session_id": "s1"});
        let path = sandbox.transcript(&event);
        let texts = blocks();
        sandbox.send(&event, "start");
        let start = last_uuid(&path);
        for text in &texts {
            assert_eq!(sandbox.hook(&event, "cat F", text), None);
        }
        parallel(&sandbox, &texts, &[2, 1, 0]);
        let lines = fs::read_to_string(&path).unwrap();
        let first_call: Value = serde_json::from_str(lines.lines().nth(2).unwrap()).unwrap();
        let fork = match at_call {
            true => first_call["uuid"].as_str().map(str::to_owned),
            false => start,
        };
        sandbox.send_after(&event, fork, "after the rewind");
        for text in &texts {
            assert_eq!(sandbox.post("s1", "cat F", text), None, "{at_call}");
        }
    }
}

#[test]
fn parallel_results_after_the_one_rewound_to_are_shown_again() {
    let order = [1, 0, 2];
    for kept in 1..=order.len() {
        let sandbox = Sandbox::new();
        let event = json!({"session_id": "s1"});
        let path = sandbox.transcript(&event);
        let texts = blocks();
        for text in &texts {
            assert_eq!(sandbox.hook(&event, "cat F", text), None);
        }
        parallel(&sandbox, &texts, &order);
        let lines = fs::read_to_string(&path).unwrap();
        let result: Value =
            serde_json::from_str(lines.lines().nth(texts.len() + kept - 1).unwrap()).unwrap();
        let fork = result["uuid"].as_str().map(str::to_owned);
        sandbox.send_after(&event, fork, "after the rewind");
        for (at, &block) in order.iter().enumerate() {
            let again = sandbox.post("s1", "cat F", &texts[block]);
            assert_eq!(again.is_some(), at < kept, "{kept} {at}");
        }
    }
}

#[test]
fn a_missing_or_unknown_transcript_folds_nothing() {
    let sandbox = Sandbox::new();
    let event = json!({"session_id": "s1"});
    let text = source(40).concat();
    assert_eq!(sandbox.hook(&event, "cat F", &text), None);
    assert_eq!(sandbox.hook(&event, "cat F", &text), None);
    append(&sandbox.transcript(&event), json!({"future": text}));
    assert_eq!(sandbox.hook(&event, "cat F", &text), None);
    assert_eq!(sandbox.codex(CODEX, &text), text);
    assert_eq!(sandbox.codex(CODEX, &text), text);
}

#[test]
fn codex_lines_cut_or_never_returned_are_shown_again() {
    let sandbox = Sandbox::new();
    let lines = source(150);
    let text = lines.concat();
    for (id, sent) in [
        (
            CODEX,
            format!(
                "Warning: truncated output\n{}…1100 tokens truncated…{}",
                lines[..3].concat(),
                lines[148..].concat()
            ),
        ),
        (OTHER, String::new()),
    ] {
        assert_eq!(sandbox.codex(id, &text), text);
        sandbox.rollout_output(id, &sent);
        assert_eq!(sandbox.codex(id, &text), text, "{id}");
        sandbox.rollout_output(id, &text);
        let again = sandbox.codex(id, &text);
        assert!(again.starts_with("[= 150 lines shown earlier"), "{again}");
    }
}

#[test]
fn codex_lines_seen_before_a_compaction_or_rollback_are_shown_again() {
    let sandbox = Sandbox::new();
    let text = source(40).concat();
    for (id, event) in [
        (
            CODEX,
            json!({"type": "compacted", "payload": {"replacement_history": []}}),
        ),
        (
            OTHER,
            json!({"type": "event_msg", "payload": {"type": "thread_rolled_back"}}),
        ),
    ] {
        sandbox.codex(id, &text);
        sandbox.rollout_output(id, &text);
        assert!(sandbox.codex(id, &text).starts_with("[= 40 lines"), "{id}");
        sandbox.rollout(id, event);
        assert_eq!(sandbox.codex(id, &text), text, "{id}");
    }
}

#[test]
fn a_repeat_of_output_that_was_shown_shortened_still_folds() {
    let sandbox = Sandbox::new();
    let text = format!(
        "{}{}",
        "waiting for the worker\n".repeat(20),
        source(9).concat()
    );
    let first = sandbox.post("s1", "./job", &text).unwrap();
    assert!(first.starts_with("waiting for the worker ×20\n"), "{first}");
    let again = sandbox.post("s1", "./job", &text).unwrap();
    assert!(
        again.starts_with("[= 29 lines shown earlier: ./job"),
        "{again}"
    );
}

#[test]
fn codex_lines_seen_only_before_a_revert_are_shown_again() {
    let sandbox = Sandbox::new();
    let [kept, first, second] = <[String; 3]>::try_from(blocks()).unwrap();
    let base = sandbox.rollout_file("2026/12/23", CODEX);
    let folds = |text: &str| sandbox.codex(CODEX, text).starts_with("[= 40 lines");
    for text in [&kept, &first, &second] {
        assert!(!folds(text));
    }
    sandbox.rollout_output(CODEX, &kept);
    let end = size(&base);
    sandbox.rollout_output(CODEX, &first);
    assert!(folds(&kept) && folds(&first));

    let next = sandbox.revert("2026/12/24", CODEX, &base, SEGMENTS[0], end);
    assert!(folds(&kept) && !folds(&first));
    let end = size(&next);
    append(&next, codex_output(&second));
    assert!(folds(&second));

    let last = sandbox.revert("2026/12/22", CODEX, &next, SEGMENTS[1], end);
    assert!(folds(&kept) && !folds(&first) && !folds(&second));
    append(&last, codex_output(&first));
    assert!(folds(&first));

    append(&last, json!({"type": "compacted", "payload": {}}));
    assert!(!folds(&kept) && !folds(&first) && !folds(&second));
}

#[test]
fn a_revert_whose_earlier_file_is_missing_or_unknown_folds_only_its_own_lines() {
    let sandbox = Sandbox::new();
    let [kept, new, _] = <[String; 3]>::try_from(blocks()).unwrap();
    let base = sandbox.rollout_file("2026/12/23", CODEX);
    let other = sandbox.rollout_file("2026/12/23", OTHER);
    for text in [&kept, &new] {
        assert_eq!(sandbox.codex(CODEX, text), *text);
    }
    append(&base, codex_output(&kept));
    append(&other, codex_output(&kept));
    for (from, segment) in [(&other, SEGMENTS[0]), (&base, SEGMENTS[1])] {
        let path = sandbox.revert("2026/12/23", CODEX, from, segment, size(from));
        append(&path, codex_output(&new));
        if from == &base {
            fs::remove_file(&base).unwrap();
        }
        assert_eq!(sandbox.codex(CODEX, &kept), kept);
        assert!(sandbox.codex(CODEX, &new).starts_with("[= 40 lines"));
    }
}

#[test]
fn a_revert_that_points_past_the_end_of_the_earlier_file_ignores_that_file() {
    let sandbox = Sandbox::new();
    let [old, new, _] = <[String; 3]>::try_from(blocks()).unwrap();
    let base = sandbox.rollout_file("2026/12/23", CODEX);
    for text in [&old, &new] {
        assert_eq!(sandbox.codex(CODEX, text), *text);
    }
    append(&base, codex_output(&old));
    let next = sandbox.revert("2026/12/23", CODEX, &base, SEGMENTS[0], size(&base) + 1);
    append(&next, codex_output(&new));
    assert_eq!(sandbox.codex(CODEX, &old), old);
    assert!(sandbox.codex(CODEX, &new).starts_with("[= 40 lines"));
}

#[test]
fn an_empty_codex_home_means_the_default_folder() {
    let sandbox = Sandbox::new();
    let text = source(40).concat();
    assert_eq!(sandbox.codex(CODEX, &text), text);
    sandbox.rollout_output(CODEX, &text);
    let session = format!("codex:{CODEX}");
    let mut child = sandbox
        .command(env!("CARGO_BIN_EXE_tessbit"))
        .env("CODEX_HOME", "")
        .args([
            "filter",
            "--mode",
            "text",
            "--pipeline",
            "--session",
            &session,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.stdout.starts_with(b"[= 40 lines"));
}

#[test]
fn only_a_whole_codex_session_id_selects_a_transcript() {
    let sandbox = Sandbox::new();
    let text = source(40).concat();
    sandbox.rollout_output(CODEX, &text);
    let shorter = &CODEX[1..];
    let prefixed = format!("0{CODEX}");
    for id in [&CODEX[24..], shorter, &prefixed, "00", OTHER, "s", ""] {
        assert_eq!(sandbox.codex(id, &text), text, "{id}");
        assert_eq!(sandbox.codex(id, &text), text, "{id}");
    }
    assert_eq!(sandbox.codex(CODEX, &text), text);
    assert!(sandbox.codex(CODEX, &text).starts_with("[= 40 lines"));
}

#[test]
fn a_workflow_subagent_folds_what_its_own_transcript_shows() {
    let sandbox = Sandbox::new();
    let event = json!({"session_id": "s1", "agent_id": "a1"});
    let text = source(40).concat();
    let runs = sandbox
        .0
        .join("home/.claude/projects/p/s/subagents/workflows");
    let result = json!({"uuid": "r", "parentUuid": null, "message": {"content": [
        {"type": "tool_result", "content": text.trim_end()}]}});
    append(&runs.join("wf_1/agent-a2.jsonl"), result.clone());
    append(&runs.join("wf_1/journal.jsonl"), result.clone());
    assert_eq!(sandbox.hook(&event, "cat F", &text), None);
    assert_eq!(sandbox.hook(&event, "cat F", &text), None);
    append(&runs.join("wf_2/agent-a1.jsonl"), result);
    let again = sandbox.hook(&event, "cat F", &text).unwrap();
    assert!(
        again.starts_with("[= 40 lines shown earlier: cat F"),
        "{again}"
    );
}

#[test]
fn only_a_regular_file_is_read_as_a_transcript() {
    let sandbox = Sandbox::new();
    let event = json!({"session_id": "s1"});
    let path = sandbox.transcript(&event);
    let text = source(40).concat();
    assert_eq!(sandbox.post("s1", "cat F", &text), None);
    let real = path.with_file_name("real");
    fs::rename(&path, &real).unwrap();
    std::os::unix::fs::symlink(&real, &path).unwrap();
    assert!(sandbox.hook(&event, "cat F", &text).is_some());

    fs::remove_file(&path).unwrap();
    let pipe = sandbox.command("mkfifo").arg(&path).status().unwrap();
    assert!(pipe.success());
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let release = path.clone();
    std::thread::spawn(move || {
        if wait
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_err()
        {
            let _ = fs::OpenOptions::new().read(true).write(true).open(release);
        }
    });
    let started = std::time::Instant::now();
    assert_eq!(sandbox.hook(&event, "cat F", &text), None);
    assert!(started.elapsed().as_secs() < 4);
    let _ = done.send(());
}

#[test]
fn the_transcript_is_read_before_the_database_is_locked() {
    let sandbox = Sandbox::new();
    let event = json!({"session_id": "s1"});
    let text = source(40).concat();
    assert_eq!(sandbox.post("s1", "cat F", &text), None);
    let mut conn = block_on(
        SqliteConnectOptions::new()
            .filename(sandbox.0.join("home/.tessbit/tessbit.db"))
            .connect(),
    )
    .unwrap();
    let mut run = |sql: &'static str| block_on(query(sql).execute(&mut conn)).unwrap();
    run("BEGIN IMMEDIATE");
    let shown = std::thread::scope(|scope| {
        let hook = scope.spawn(|| sandbox.hook(&event, "cat F", &text));
        std::thread::sleep(std::time::Duration::from_secs(2));
        run(
            "INSERT INTO session_output(session_id, command, sha256, windows)
             SELECT session_id, 'cat OTHER', sha256, windows FROM session_output",
        );
        run("DELETE FROM session_output WHERE command = 'cat F'");
        run("COMMIT");
        hook.join().unwrap().unwrap()
    });
    assert!(
        shown.starts_with("[= 40 lines shown earlier: cat F, lines 1-40 | "),
        "{shown}"
    );
    assert_eq!(sandbox.recall(shown.as_bytes()), text.as_bytes());
}
