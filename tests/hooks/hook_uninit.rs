#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-hook-uninit-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        for dir in ["home", "bin", "a", "b", "plain"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let claude = root.join("bin/claude");
        fs::write(&claude, "#!/bin/sh\necho '2.1.352 (Claude Code)'\n").unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        let sandbox = Self(root);
        for dir in ["a", "b"] {
            sandbox.run(dir, "git", &["init", "--quiet"], b"");
        }
        sandbox.run(
            "a",
            "git",
            &["-c", "user.name=T", "-c", "user.email=t@example.test"]
                .into_iter()
                .chain(["commit", "--quiet", "--allow-empty", "-m", "init"])
                .collect::<Vec<_>>(),
            b"",
        );
        sandbox.run(
            "a",
            "git",
            &["worktree", "add", "--quiet", "-b", "linked", "../linked"],
            b"",
        );
        sandbox
    }

    fn call(&self, dir: &str, program: &str, args: &[&str], input: &[u8]) -> Output {
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .env("HOME", self.0.join("home"))
            .env("CLAUDE_CONFIG_DIR", self.0.join("home/.claude"))
            .env("CODEX_HOME", self.0.join("home/.codex"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.0.join("bin").display()),
            )
            .current_dir(self.0.join(dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn run(&self, dir: &str, program: &str, args: &[&str], input: &[u8]) -> Vec<u8> {
        let output = self.call(dir, program, args, input);
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
        output.stdout
    }

    fn tessbit(&self, dir: &str, args: &[&str], input: &[u8]) -> Vec<u8> {
        self.run(dir, env!("CARGO_BIN_EXE_tessbit"), args, input)
    }

    fn stats(&self, dir: &str, args: &[&str]) -> Value {
        let args = [&["stats", "--json"], args].concat();
        serde_json::from_slice(&self.tessbit(dir, &args, b"")).unwrap()
    }

    fn calls(&self, dir: &str) -> u64 {
        self.stats(dir, &[])["total"]["calls"].as_u64().unwrap()
    }

    fn all_calls(&self) -> u64 {
        self.stats("plain", &["--all"])["total"]["calls"]
            .as_u64()
            .unwrap()
    }

    fn post(&self, dir: &str, stdout: &str) -> Vec<u8> {
        let event = json!({
            "session_id": "synthetic-session", "hook_event_name": "PostToolUse",
            "tool_name": "Bash", "tool_use_id": "synthetic-tool", "cwd": self.0.join(dir),
            "tool_input": {"command": "./build.sh"},
            "tool_response": {
                "stdout": stdout, "stderr": "", "interrupted": false, "isImage": false
            }
        });
        self.tessbit(
            dir,
            &["hook", "claude"],
            &serde_json::to_vec(&event).unwrap(),
        )
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn listing(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            paths.extend(listing(&path));
        }
        paths.push(path);
    }
    paths.sort();
    paths
}

#[test]
fn reduced_hook_calls_are_recorded_for_uninitialized_scopes_and_linked_worktrees() {
    let sandbox = Sandbox::new();
    sandbox.tessbit("a", &["init", "--agent", "claude"], b"");
    let repeated = "INFO waiting for worker 14\n".repeat(60);

    let replaced: Value = serde_json::from_slice(&sandbox.post("linked", &repeated)).unwrap();
    assert_eq!(
        replaced["hookSpecificOutput"]["updatedToolOutput"]["stdout"],
        "INFO waiting for worker 14 ×60\n"
    );
    assert_eq!((sandbox.calls("linked"), sandbox.calls("a")), (1, 1));
    let linked = sandbox.stats("linked", &[]);
    assert_eq!(linked["total"]["input_bytes"], repeated.len());
    assert!(linked["total"]["saved_bytes"].as_u64().unwrap() > 0);
    let status = String::from_utf8(sandbox.tessbit("linked", &["status"], b"")).unwrap();
    assert!(status.contains("Initialized: false"), "{status}");
    let memory = sandbox.call(
        "linked",
        env!("CARGO_BIN_EXE_tessbit"),
        &["memory", "add"],
        b"note",
    );
    assert!(!memory.status.success(), "{memory:?}");

    let before = [
        listing(&sandbox.0.join("b")),
        listing(&sandbox.0.join("plain")),
    ];
    assert_eq!(sandbox.all_calls(), 1);
    for dir in ["b", "plain"] {
        let output = sandbox.tessbit(
            dir,
            &["filter", "--mode", "logs", "--pipeline"],
            repeated.as_bytes(),
        );
        assert_eq!(output, "INFO waiting for worker 14 ×60\n".as_bytes());
    }
    assert_eq!(sandbox.all_calls(), 3);
    assert_eq!(
        [
            listing(&sandbox.0.join("b")),
            listing(&sandbox.0.join("plain"))
        ],
        before
    );
    assert_eq!((sandbox.calls("b"), sandbox.calls("plain")), (1, 1));

    for dir in ["linked", "b", "plain"] {
        assert!(sandbox.post(dir, "one\ntwo\n").is_empty());
        sandbox.tessbit(
            dir,
            &["filter", "--mode", "logs", "--pipeline"],
            b"one\ntwo\n",
        );
    }
    sandbox.tessbit(
        "a",
        &["filter", "--mode", "logs", "--pipeline"],
        b"one\ntwo\n",
    );
    assert_eq!(sandbox.all_calls(), 3);

    let all = sandbox.stats("plain", &["--all"]);
    let scopes = all["scopes"].as_array().unwrap();
    assert_eq!(scopes.len(), 3, "{all}");
    assert_eq!(
        scopes
            .iter()
            .map(|s| s["calls"].as_u64().unwrap())
            .sum::<u64>(),
        3
    );
    let linked_row = scopes
        .iter()
        .find(|s| s["scope_id"] == linked["scope_id"])
        .unwrap();
    assert!(linked_row["project_id"].is_string());
    assert!(sandbox.stats("a", &[]).get("scopes").is_none());
    let text = String::from_utf8(sandbox.tessbit("plain", &["stats", "--all"], b"")).unwrap();
    assert!(text.contains("\nScopes\n"), "{text}");

    let stored = sandbox.call(
        "a",
        env!("CARGO_BIN_EXE_tessbit"),
        &["filter", "--mode", "logs", "--store"],
        repeated.as_bytes(),
    );
    let stderr = String::from_utf8(stored.stderr).unwrap();
    let reference = stderr.trim().rsplit(' ').next().unwrap();
    assert_eq!(
        sandbox.tessbit("a", &["recall", reference], b""),
        repeated.as_bytes()
    );
    let recalled = sandbox.call(
        "linked",
        env!("CARGO_BIN_EXE_tessbit"),
        &["recall", reference],
        b"",
    );
    assert!(!recalled.status.success(), "{recalled:?}");

    let a_calls = sandbox.calls("a");
    sandbox.run(
        "a",
        "git",
        &["worktree", "remove", "--force", "../linked"],
        b"",
    );
    assert_eq!(sandbox.calls("a"), a_calls);
}

#[test]
fn a_hook_recorded_directory_can_be_initialized_after_git_init() {
    let sandbox = Sandbox::new();
    sandbox.tessbit("a", &["init", "--agent", "claude"], b"");
    let repeated = "npm WARN deprecated x\n".repeat(40);
    assert!(!sandbox.post("plain", &repeated).is_empty());
    sandbox.tessbit(
        "plain",
        &["filter", "--mode", "logs", "--pipeline"],
        repeated.as_bytes(),
    );
    assert_eq!(sandbox.calls("plain"), 2);
    sandbox.run("plain", "git", &["init", "--quiet"], b"");
    sandbox.tessbit("plain", &["init"], b"");
    let status = String::from_utf8(sandbox.tessbit("plain", &["status"], b"")).unwrap();
    assert!(status.contains("Initialized: true"), "{status}");
    sandbox.tessbit("plain", &["memory", "add"], b"note");
    assert_eq!(sandbox.calls("plain"), 2);
}

#[test]
fn the_same_response_imported_in_two_worktrees_counts_once() {
    let sandbox = Sandbox::new();
    let response = br#"{"id":"resp1","usage":{"input_tokens":10,"output_tokens":1}}"#;
    for (dir, expected) in [("a", "Imported\n"), ("linked", "Already imported\n")] {
        sandbox.tessbit(dir, &["init"], b"");
        let out = sandbox.tessbit(dir, &["usage", "import"], response);
        assert_eq!(String::from_utf8(out).unwrap(), expected);
    }
    let usage = &sandbox.stats("a", &[])["usage"][0];
    assert_eq!(
        (usage["responses"].clone(), usage["input_tokens"].clone()),
        (1.into(), 10.into())
    );
}
