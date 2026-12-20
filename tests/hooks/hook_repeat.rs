#![cfg(unix)]

use futures_executor::block_on;
use serde_json::{Value, json};
use sqlx_core::{connection::ConnectOptions, query_scalar::query_scalar};
use sqlx_sqlite::SqliteConnectOptions;
use std::{
    fs,
    io::Write,
    path::PathBuf,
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
        let mut event = json!({
            "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "cwd": self.project(), "tool_input": {"command": command}
        });
        if let Some(session) = session {
            event["session_id"] = json!(session);
        }
        let out = self.tessbit(
            &["hook", "claude", "--store"],
            &serde_json::to_vec(&event).unwrap(),
        );
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        let out: Value = serde_json::from_slice(&out.stdout).unwrap();
        let rewritten = out["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap();
        assert_eq!(
            rewritten.contains("--session"),
            session.is_some(),
            "{rewritten}"
        );
        let original = self.command("/bin/bash").args(["-c", command]).output();
        let ran = self.command("/bin/bash").args(["-c", rewritten]).output();
        let (original, ran) = (original.unwrap(), ran.unwrap());
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        assert!(ran.stderr.is_empty(), "{ran:?}");
        (original.stdout, ran.stdout)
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
        let mut event = json!({
            "session_id": session, "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_input": {"command": command},
            "tool_response": {"stdout": stdout, "stderr": "", "interrupted": false, "isImage": false}
        });
        if let Some(agent) = agent {
            event["agent_id"] = json!(agent);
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
    assert!(markers(&again).is_empty());
    assert_eq!(sandbox.recall(&again), original);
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
    filter(&["--session", "claude:s1"], &paths[100..141]);
    let plain = filter(&[], &paths);
    let session = filter(&["--session", "claude:s1"], &paths);
    assert!(
        session.len() <= plain.len(),
        "{} > {}",
        session.len(),
        plain.len()
    );
}
