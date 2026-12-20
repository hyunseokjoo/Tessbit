#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

const TRAILER: &[u8] = b"\x1etessbit-exit:";

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(init: bool) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-hook-cap-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        for dir in ["home", "project"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let sandbox = Self(root.canonicalize().unwrap());
        if init {
            assert!(sandbox.tessbit(&["init"], b"").status.success());
        }
        sandbox
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", self.0.join("home"))
            .env("CLAUDE_CONFIG_DIR", self.0.join("home/.claude"))
            .env("CODEX_HOME", self.0.join("home/.codex"))
            .env("PATH", "/usr/bin:/bin")
            .current_dir(self.0.join("project"));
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

    fn script(&self, name: &str, body: &str) {
        let path = self.0.join("project").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn rewrite(&self, command: &str) -> String {
        static SESSION: AtomicU32 = AtomicU32::new(0);
        let event = json!({
            "session_id": format!("s{}", SESSION.fetch_add(1, Ordering::Relaxed)), "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "cwd": self.0.join("project"), "tool_input": {"command": command}
        });
        let out = self.tessbit(
            &["hook", "claude", "--store"],
            &serde_json::to_vec(&event).unwrap(),
        );
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        let out: Value = serde_json::from_slice(&out.stdout).unwrap();
        out["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn shell(&self, shell: &str, command: &str) -> Output {
        self.command(shell).args(["-c", command]).output().unwrap()
    }

    fn post(&self, stdout: &str, stderr: &str) -> Option<String> {
        static SESSION: AtomicU32 = AtomicU32::new(0);
        let event = json!({
            "session_id": format!("p{}", SESSION.fetch_add(1, Ordering::Relaxed)), "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_input": {"command": "cat a; cat F"},
            "tool_response": {"stdout": stdout, "stderr": stderr, "interrupted": false, "isImage": false}
        });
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
        let (_, rest) = text.split_once("restore: tessbit recall ").unwrap();
        let back = self.tessbit(&["recall", &rest[..17]], b"");
        assert!(back.status.success(), "{back:?}");
        back.stdout
    }

    fn stats(&self) -> Value {
        serde_json::from_slice(&self.tessbit(&["stats", "--json"], b"").stdout).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn source(count: usize) -> String {
    (1..=count)
        .map(|i| format!("    let value_{i} = compute({i}, \"row {i}\");\n"))
        .collect()
}

fn shells() -> Vec<&'static str> {
    ["/bin/bash", "/bin/zsh", "/usr/bin/zsh"]
        .into_iter()
        .filter(|shell| std::path::Path::new(shell).exists())
        .collect()
}

fn has_trailer(output: &[u8]) -> bool {
    output.windows(TRAILER.len()).any(|w| w == TRAILER)
}

#[test]
fn long_output_keeps_its_ends_and_a_separate_recall_returns_the_exact_bytes() {
    let sandbox = Sandbox::new(true);
    let text = format!(
        "{}error: kept from the middle\n{}no newline at the end",
        source(300),
        source(300)
    );
    fs::write(sandbox.0.join("project/F"), &text).unwrap();
    for shell in shells() {
        let command = sandbox.rewrite("cat F");
        assert!(command.ends_with(" --cap"), "{command}");
        let ran = sandbox.shell(shell, &command);
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        assert!(ran.stderr.is_empty(), "{ran:?}");
        assert!(!has_trailer(&ran.stdout));
        let shown = String::from_utf8(ran.stdout.clone()).unwrap();
        assert!(shown.chars().count() < 8_200, "{}", shown.len());
        assert!(shown.starts_with("    let value_1 = "), "{shown}");
        assert!(shown.ends_with("no newline at the end"), "{shown}");
        let kept: Vec<&str> = shown
            .lines()
            .filter(|l| !l.starts_with("    let value_"))
            .collect();
        assert_eq!(kept.len(), 4, "{kept:?}");
        assert!(kept[0].starts_with("… ") && kept[0].contains(" lines omitted, restore: "));
        assert_eq!(kept[1], "error: kept from the middle");
        assert!(kept[2].starts_with("… "));
        assert_eq!(kept[3], "no newline at the end");
        assert_eq!(sandbox.recall(&ran.stdout), text.as_bytes());
    }
    let stats = sandbox.stats();
    let cap = stats["filters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["mode"] == "cap")
        .unwrap_or_else(|| panic!("{stats}"));
    assert_eq!(cap["input_bytes"], text.len() * shells().len());
}

#[test]
fn nonzero_exit_output_is_not_cut_and_the_exit_status_survives_pipefail() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(600)).unwrap();
    sandbox.script("fail.sh", "cat F\necho 'warning: on stderr' >&2\nexit 3\n");
    sandbox.script("ok.sh", "cat F\n");
    for (command, status) in [
        ("./fail.sh", 3),
        ("cat missing", 1),
        ("grep -n value F && grep -n value missing", 2),
        ("grep -n value missing | head -n 1000", 0),
        ("grep -n value F | head -n 1000", 0),
    ] {
        for shell in shells() {
            let rewritten = sandbox.rewrite(command);
            assert!(rewritten.contains("--cap"), "{rewritten}");
            let original = sandbox.shell(shell, &format!("{{ {command}; }} 2>&1"));
            let ran = sandbox.shell(shell, &rewritten);
            assert_eq!(original.status.code(), Some(status), "{shell} {command}");
            assert_eq!(ran.status.code(), Some(status), "{shell} {rewritten}");
            assert!(!has_trailer(&ran.stdout), "{shell} {command}");
            match command {
                "grep -n value F && grep -n value missing" => {
                    assert!(ran.stdout.len() < original.stdout.len());
                    assert!(
                        ran.stdout
                            .ends_with(b"grep: missing: No such file or directory\n")
                    );
                }
                _ if status != 0 => assert_eq!(ran.stdout, original.stdout, "{shell} {command}"),
                _ => {}
            }
        }
    }
}

#[test]
fn a_killed_group_keeps_its_signal_status_and_output() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(600)).unwrap();
    sandbox.script("die.sh", "cat F\nkill -9 $PPID\n");
    for shell in shells() {
        let rewritten = sandbox.rewrite("./die.sh");
        let ran = sandbox.shell(shell, &rewritten);
        assert_ne!(ran.status.code(), Some(0), "{shell} {ran:?}");
        assert_eq!(ran.stdout, source(600).as_bytes(), "{shell}");
    }
}

#[test]
fn output_that_logs_mode_brings_under_the_cap_is_not_cut() {
    let sandbox = Sandbox::new(true);
    let text = "INFO waiting for worker 14\n".repeat(400);
    fs::write(sandbox.0.join("project/F"), &text).unwrap();
    let ran = sandbox.shell("/bin/bash", &sandbox.rewrite("cat F"));
    assert_eq!(ran.status.code(), Some(0));
    assert_eq!(ran.stdout, "INFO waiting for worker 14 ×400\n".as_bytes());
}

#[test]
fn without_storage_the_long_output_is_returned_whole() {
    let sandbox = Sandbox::new(false);
    let text = source(600);
    fs::write(sandbox.0.join("project/F"), &text).unwrap();
    let ran = sandbox.shell("/bin/bash", &sandbox.rewrite("cat F"));
    assert_eq!(ran.status.code(), Some(0), "{ran:?}");
    assert!(ran.stderr.is_empty(), "{ran:?}");
    assert_eq!(ran.stdout, text.as_bytes());
    assert_eq!(sandbox.post(&text, ""), None);
}

#[test]
fn a_missing_or_malformed_status_trailer_means_no_cut() {
    let sandbox = Sandbox::new(true);
    let text = source(600);
    let filter = ["filter", "--mode", "logs", "--pipeline", "--cap"];
    for input in [
        text.clone(),
        format!("{text}\n\x1etessbit-exit:x\n"),
        format!("{text}\n\x1etessbit-exit:3\n"),
    ] {
        let out = sandbox.tessbit(&filter, input.as_bytes());
        assert!(out.stderr.is_empty(), "{out:?}");
        let expected = input.replace("\n\x1etessbit-exit:3\n", "");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
    }
    let out = sandbox.tessbit(&filter, format!("{text}\n\x1etessbit-exit:3\n").as_bytes());
    assert_eq!(out.status.code(), Some(3));
    let late = format!("{text}\n\x1etessbit-exit:0\nlate background line\n");
    let out = sandbox.tessbit(&filter, late.as_bytes());
    assert_eq!(out.status.code(), Some(0));
    assert!(!has_trailer(&out.stdout));
    assert!(out.stdout.ends_with(b"late background line\n"));
    assert_eq!(
        sandbox.recall(&out.stdout),
        format!("{text}late background line\n").as_bytes()
    );
}

#[test]
fn post_tool_use_cuts_long_stdout_only_without_stderr() {
    let sandbox = Sandbox::new(true);
    let text = source(600);
    let cut = sandbox.post(&text, "").unwrap();
    assert!(cut.len() < 8_200);
    assert_eq!(sandbox.recall(cut.as_bytes()), text.as_bytes());
    assert_eq!(sandbox.post(&text, "warning: something\n"), None);
}
