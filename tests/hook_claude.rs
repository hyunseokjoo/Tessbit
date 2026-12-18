//! TB-17 CLI acceptance tests, pending TB-15 and `hook claude` dispatch wiring.
//! All inputs are synthetic. No Claude process, user account or hook installation.

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sandbox {
    root: PathBuf,
    home: PathBuf,
    project: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-hook-claude-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let home = root.join("home");
        let project = root.join("project");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&project).unwrap();
        Self {
            root,
            home,
            project,
        }
    }

    fn invoke(&self, args: &[&str], input: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env("XDG_STATE_HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.home)
            .env("APPDATA", &self.home)
            .env("LOCALAPPDATA", &self.home)
            .env("RUST_TEST_THREADS", "1")
            .current_dir(&self.project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {:?}",
            output.stderr
        );
        assert!(output.stderr.is_empty(), "{args:?}: {:?}", output.stderr);
        output
    }

    fn hook(&self, input: &[u8]) -> Vec<u8> {
        self.invoke(&["hook", "claude"], input).stdout
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn event() -> Value {
    json!({
        "session_id": "synthetic-session", "transcript_path": "/synthetic/not-readable.jsonl",
        "cwd": "/synthetic/not-a-real-directory", "permission_mode": "default",
        "hook_event_name": "PostToolUse", "tool_name": "Bash",
        "tool_use_id": "synthetic-tool",
        "tool_input": {"command": "touch NEVER_EXECUTED"},
        "tool_response": {
            "stdout": "repeated build line\n".repeat(5),
            "stderr": "error: keep this diagnostic\n", "interrupted": false,
            "isImage": false, "exitCode": 1, "exit_code": 1, "signal": null,
            "future": {"nested": [{"stdout": "unchanged", "stderr": "unchanged"}]}
        }
    })
}

fn assert_replacement(output: &[u8], input: &Value) {
    let actual: Value = serde_json::from_slice(output).unwrap();
    let mut expected = input["tool_response"].clone();
    expected["stdout"] = json!("repeated build line ×5\n");
    assert_eq!(
        actual,
        json!({
            "hookSpecificOutput": {"hookEventName": "PostToolUse", "updatedToolOutput": expected}
        })
    );
}

#[test]
fn synthetic_bash_stdout_is_replaced_without_initializing_or_executing() {
    let sandbox = Sandbox::new();
    let input = event();
    assert_replacement(&sandbox.hook(&serde_json::to_vec(&input).unwrap()), &input);
    assert!(!sandbox.project.join("NEVER_EXECUTED").exists());
    assert_eq!(fs::read_dir(&sandbox.home).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&sandbox.project).unwrap().count(), 0);
}

#[test]
fn other_events_tools_images_and_unsupported_results_exit_zero_without_instructions() {
    let sandbox = Sandbox::new();
    for (field, value) in [
        ("hook_event_name", json!("PreToolUse")),
        ("hook_event_name", json!("PostToolUseFailure")),
        ("tool_name", json!("Read")),
        ("tool_name", json!("mcp__example__Bash")),
        ("tool_response", json!("raw output")),
        ("tool_response", Value::Null),
    ] {
        let mut input = event();
        input[field] = value;
        assert!(
            sandbox
                .hook(&serde_json::to_vec(&input).unwrap())
                .is_empty()
        );
    }
    for (field, value) in [
        ("isImage", json!(true)),
        ("isImage", json!("false")),
        ("interrupted", json!(0)),
        ("stdout", json!({"text": "unsupported"})),
        ("stdout", json!("\0binary")),
        ("stderr", Value::Null),
        ("stdout", json!("no repeated lines\n")),
        ("stdout", json!("")),
    ] {
        let mut input = event();
        input["tool_response"][field] = value;
        assert!(
            sandbox
                .hook(&serde_json::to_vec(&input).unwrap())
                .is_empty()
        );
    }
    assert_eq!(fs::read_dir(&sandbox.home).unwrap().count(), 0);
}

#[test]
fn malformed_stdin_exits_zero_without_instructions() {
    let sandbox = Sandbox::new();
    for bytes in [
        &b""[..],
        b"{",
        b"null",
        b"[]",
        b"{} {}",
        b"\xff",
        b"{\"tool_response\":{}}",
    ] {
        assert!(sandbox.hook(bytes).is_empty());
    }
    assert_eq!(fs::read_dir(&sandbox.home).unwrap().count(), 0);
}

#[test]
fn current_scope_logs_policy_survives_processes_and_hooks_do_not_record_measurements() {
    let mut sandbox = Sandbox::new();
    sandbox.invoke(&["init"], b"");
    sandbox.invoke(&["bit", "disable", "compression.logs"], b"");
    let before = sandbox.invoke(&["stats", "--json"], b"").stdout;
    let input = event();
    let bytes = serde_json::to_vec(&input).unwrap();
    for _ in 0..2 {
        assert!(sandbox.hook(&bytes).is_empty());
    }
    assert_eq!(sandbox.invoke(&["stats", "--json"], b"").stdout, before);

    // Same HOME/DB, independent uninitialized scope: policy defaults to enabled.
    let original_project = sandbox.project.clone();
    sandbox.project = sandbox.root.join("other-project");
    fs::create_dir(&sandbox.project).unwrap();
    assert_replacement(&sandbox.hook(&bytes), &input);
    sandbox.project = original_project;
    assert!(sandbox.hook(&bytes).is_empty());

    sandbox.invoke(&["bit", "enable", "compression.logs"], b"");
    assert_replacement(&sandbox.hook(&bytes), &input);
    assert_eq!(sandbox.invoke(&["stats", "--json"], b"").stdout, before);
    assert!(!sandbox.project.join("NEVER_EXECUTED").exists());
}
