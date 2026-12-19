//! TB-18 CLI tests for `tessbit hook codex`. Synthetic events only; no Codex
//! process, user account or hook installation.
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
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-hook-codex-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("project")).unwrap();
        Self(root)
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn tessbit(&self, args: &[&str], input: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", self.home())
            .current_dir(self.0.join("project"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        output
    }

    fn hook(&self, event: &Value) -> Vec<u8> {
        let output = self.tessbit(&["hook", "codex"], &serde_json::to_vec(event).unwrap());
        assert!(output.stderr.is_empty(), "{output:?}");
        output.stdout
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pre(command: &str) -> Value {
    json!({
        "session_id": "synthetic", "turn_id": "t", "hook_event_name": "PreToolUse",
        "tool_name": "Bash", "tool_use_id": "u", "cwd": "/synthetic",
        "permission_mode": "default", "model": "m",
        "tool_input": {"command": command}
    })
}

/// The passwd login shell Codex runs commands with, when the hook supports it
/// (bash or zsh) and the binary path needs no quoting.
fn supported_login_shell() -> Option<PathBuf> {
    let shell = unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() || (*entry).pw_shell.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr((*entry).pw_shell)
            .to_string_lossy()
            .into_owned()
    };
    let plain_path = env!("CARGO_BIN_EXE_tessbit")
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./+-@%:,".contains(c));
    let name = Path::new(&shell).file_name().and_then(|n| n.to_str());
    (plain_path && matches!(name, Some("bash" | "zsh"))).then(|| PathBuf::from(&shell))
}

#[test]
fn cargo_test_is_rewritten_once_and_keeps_its_exit_code_and_one_record() {
    let sandbox = Sandbox::new();
    let output = sandbox.hook(&pre("cargo test"));
    let Some(shell) = supported_login_shell() else {
        assert!(output.is_empty());
        return;
    };
    let output: Value = serde_json::from_slice(&output).unwrap();
    let hook = &output["hookSpecificOutput"];
    assert_eq!(hook["hookEventName"], "PreToolUse");
    assert_eq!(hook["permissionDecision"], "allow");
    let command = hook["updatedInput"]["command"].as_str().unwrap();
    assert_eq!(
        command,
        format!(
            "set -o pipefail; cargo test | {} filter --mode logs --pipeline",
            env!("CARGO_BIN_EXE_tessbit")
        )
    );
    // Feeding the rewritten request back changes nothing.
    assert!(sandbox.hook(&pre(command)).is_empty());

    // Run it as Codex would (`<login shell> -lc`), with a fake failing cargo
    // first on PATH.
    sandbox.tessbit(&["init"], b"");
    let bin = sandbox.0.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("cargo"),
        "#!/bin/sh\nfor i in 1 2 3 4 5; do echo '   Compiling demo v0.1.0'; done\necho 'test result: FAILED. 0 passed; 1 failed'\necho 'error: test failed' >&2\nexit 101\n",
    )
    .unwrap();
    fs::set_permissions(bin.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();
    let ran = Command::new(&shell)
        .args(["-lc", command])
        .env_clear()
        .env("HOME", sandbox.home())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .current_dir(sandbox.0.join("project"))
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(101));
    assert_eq!(
        String::from_utf8(ran.stdout).unwrap(),
        "   Compiling demo v0.1.0 ×5\ntest result: FAILED. 0 passed; 1 failed\n"
    );
    assert_eq!(ran.stderr, b"error: test failed\n");
    let stats: Value =
        serde_json::from_slice(&sandbox.tessbit(&["stats", "--json"], b"").stdout).unwrap();
    assert_eq!(stats["total"]["calls"], 1, "{stats}");
}

#[test]
fn other_commands_tools_events_and_malformed_input_pass_unchanged() {
    let sandbox = Sandbox::new();
    for command in [
        "cargo test | tail",
        "cargo test 2>&1",
        "cargo build",
        "rm -rf x",
    ] {
        assert!(sandbox.hook(&pre(command)).is_empty(), "{command}");
    }
    for (field, value) in [
        ("hook_event_name", json!("PostToolUse")),
        ("hook_event_name", json!("PermissionRequest")),
        ("tool_name", json!("apply_patch")),
        ("tool_input", Value::Null),
    ] {
        let mut event = pre("cargo test");
        event[field] = value;
        assert!(sandbox.hook(&event).is_empty(), "{field}");
    }
    for bytes in [&b""[..], b"{", b"null", b"\xff"] {
        let output = sandbox.tessbit(&["hook", "codex"], bytes);
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
    assert_eq!(fs::read_dir(sandbox.home()).unwrap().count(), 0);
}
