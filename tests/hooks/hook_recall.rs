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
    fn new(lines: usize, changed_every: usize) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-hook-recall-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["home", "project"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let sandbox = Self(root);
        let text = |changed: bool| {
            (0..lines)
                .map(|i| match changed && i % changed_every == 0 {
                    true => format!("줄 {i} 바뀐 내용\n"),
                    false => format!("줄 {i} 원래 내용\n"),
                })
                .collect::<String>()
        };
        let file = sandbox.project().join("a.txt");
        fs::write(&file, text(false)).unwrap();
        sandbox
            .shell("git init -q && git add . && git -c user.email=t@t -c user.name=t commit -qm i");
        fs::write(&file, text(true)).unwrap();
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
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(self.project());
        command
    }

    fn shell(&self, script: &str) -> Output {
        self.command("/bin/bash")
            .args(["-c", script])
            .output()
            .unwrap()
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

    fn rewrite(&self, hook: &[&str], command: &str) -> String {
        let event = json!({
            "session_id": "synthetic", "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "cwd": self.project(), "tool_input": {"command": command}
        });
        let out = self.tessbit(hook, &serde_json::to_vec(&event).unwrap());
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        let out: Value = serde_json::from_slice(&out.stdout).unwrap();
        out["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn stored_originals(&self) -> i64 {
        let db = self.0.join("home/.tessbit/tessbit.db");
        if !db.exists() {
            return 0;
        }
        block_on(async {
            let mut conn = SqliteConnectOptions::new()
                .filename(db)
                .connect()
                .await
                .unwrap();
            query_scalar("SELECT COUNT(*) FROM stored_original")
                .fetch_one(&mut conn)
                .await
                .unwrap()
        })
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn reference(stdout: &[u8]) -> String {
    let text = std::str::from_utf8(stdout).unwrap();
    let footer = text.lines().last().unwrap();
    let (_, reference) = footer.rsplit_once("| tessbit recall ").unwrap();
    reference.strip_suffix(']').unwrap().to_owned()
}

#[test]
fn hook_recall_restores_the_exact_original_of_a_summarized_segment() {
    let sandbox = Sandbox::new(400, 40);
    assert!(sandbox.tessbit(&["init"], b"").status.success());
    let command = sandbox.rewrite(&["hook", "claude", "--store"], "git status && git diff");
    assert!(
        command.contains(" filter --mode git-status --pipeline --session claude:synthetic --label 'git status' --cap && git diff 2>&1 | ")
            && command.ends_with(" summarize --store diff --pipeline"),
        "{command}"
    );
    let original = sandbox.shell("git diff 2>&1");
    let ran = sandbox.shell(&command);
    assert_eq!(ran.status.code(), Some(0));
    assert!(ran.stderr.is_empty(), "{ran:?}");
    assert!(ran.stdout.len() < original.stdout.len() / 2);
    let reference = reference(&ran.stdout);
    let back = sandbox.tessbit(&["recall", &reference], b"");
    assert!(back.status.success(), "{back:?}");
    assert_eq!(back.stdout, original.stdout);
    assert_eq!(sandbox.stored_originals(), 1);
    let stats = sandbox.tessbit(&["stats", "--json"], b"");
    let stats = String::from_utf8(stats.stdout).unwrap();
    assert!(stats.contains("\"mode\":\"summary-diff\""), "{stats}");
}

#[test]
fn hook_recall_stores_nothing_without_consent() {
    let sandbox = Sandbox::new(400, 40);
    assert!(sandbox.tessbit(&["init"], b"").status.success());
    let command = sandbox.rewrite(&["hook", "claude"], "git status && git diff");
    assert!(!command.contains("--store"), "{command}");
    assert!(
        command.ends_with(" filter --mode diff --pipeline"),
        "{command}"
    );
    let ran = sandbox.shell(&command);
    assert_eq!(ran.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&ran.stdout).contains("tessbit recall"));
    assert_eq!(sandbox.stored_originals(), 0);
}

#[test]
fn hook_recall_returns_the_lossless_filter_when_storage_fails() {
    let sandbox = Sandbox::new(400, 40);
    let command = sandbox.rewrite(&["hook", "claude", "--store"], "git diff");
    let ran = sandbox.shell(&command);
    assert_eq!(ran.status.code(), Some(0));
    assert!(ran.stderr.is_empty(), "{ran:?}");
    let lossless = sandbox.shell(&format!(
        "git diff 2>&1 | {} filter --mode diff",
        env!("CARGO_BIN_EXE_tessbit")
    ));
    assert_eq!(ran.stdout, lossless.stdout);
    assert!(!String::from_utf8_lossy(&ran.stdout).contains("tessbit recall"));
    assert_eq!(sandbox.stored_originals(), 0);
}

#[test]
fn hook_recall_keeps_no_original_when_the_summary_saves_nothing() {
    let sandbox = Sandbox::new(2, 40);
    sandbox.shell("git checkout -q a.txt && chmod +x a.txt");
    assert!(sandbox.tessbit(&["init"], b"").status.success());
    let command = sandbox.rewrite(&["hook", "claude", "--store"], "git diff");
    let original = sandbox.shell("git diff 2>&1");
    let lossless = sandbox.shell(&format!(
        "git diff 2>&1 | {} filter --mode diff",
        env!("CARGO_BIN_EXE_tessbit")
    ));
    let ran = sandbox.shell(&command);
    assert_eq!(ran.status.code(), Some(0));
    assert_eq!(ran.stdout, lossless.stdout);
    assert!(ran.stdout.len() <= original.stdout.len());
    assert!(!String::from_utf8_lossy(&ran.stdout).contains("tessbit recall"));
    assert_eq!(sandbox.stored_originals(), 0);
}
