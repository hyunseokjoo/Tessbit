use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("tessbit-hook-segments-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        for dir in ["home", "project", "project/d"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let project = root.join("project");
        fs::write(project.join("d/marker"), "").unwrap();
        fs::write(project.join("a.txt"), "foo\nfoo\nfoo\n").unwrap();
        fs::write(project.join("q.txt"), "';\n").unwrap();
        fs::write(project.join("'"), "';\n").unwrap();
        Self(root)
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    fn rewrite(&self, command: &str) -> String {
        let event = json!({
            "session_id": "synthetic", "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "cwd": "/synthetic", "permission_mode": "default",
            "tool_input": {"command": command}
        });
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(["hook", "claude"])
            .env_clear()
            .env("HOME", self.home())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&event).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        if output.stdout.is_empty() {
            return command.into();
        }
        let output: Value = serde_json::from_slice(&output.stdout).unwrap();
        output["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .into()
    }

    fn status(&self, shell: &Path, command: &str) -> Option<i32> {
        Command::new(shell)
            .args(["-c", command])
            .env_clear()
            .env("HOME", self.home())
            .env("PATH", "/usr/bin:/bin")
            .current_dir(self.0.join("project"))
            .stdin(Stdio::null())
            .output()
            .unwrap()
            .status
            .code()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn shells() -> Vec<PathBuf> {
    ["/bin/bash", "/bin/zsh", "/usr/bin/zsh"]
        .into_iter()
        .map(PathBuf::from)
        .filter(|shell| shell.exists())
        .collect()
}

#[test]
fn rewritten_commands_keep_their_exit_status_under_bash_and_zsh() {
    let sandbox = Sandbox::new();
    let shells = shells();
    assert!(!shells.is_empty());
    for (command, wrapped) in [
        ("ls d && cd $_ && test -f marker", false),
        ("ls d && test \"$_\" = d", false),
        ("grep foo a.txt | head -n -1", false),
        ("grep foo a.txt | head -0", false),
        ("grep foo a.txt | head -n 0", false),
        ("grep foo a.txt | head -n 2147483648", false),
        ("grep foo a.txt | tail -n 9223372036854775807", false),
        ("grep $'\\';' q.txt \\'", false),
        ("ls d && cd $~_ && test -f marker", false),
        ("grep foo a.txt; test -o pipefail", false),
        ("grep foo a.txt | tail -n 2 -n 3", false),
        ("grep foo a.txt | tail -1 -2", false),
        ("grep foo a.txt | head -n 1 -2", false),
        ("grep foo a.txt | timeout abc head -n 2", false),
        ("grep foo a.txt | head -n 2", true),
        ("grep foo a.txt | tail -n +2", true),
        ("grep foo a.txt | head -2147483647", true),
    ] {
        let rewritten = sandbox.rewrite(command);
        assert_eq!(rewritten != command, wrapped, "{command} -> {rewritten}");
        for shell in &shells {
            assert_eq!(
                sandbox.status(shell, command),
                sandbox.status(shell, &rewritten),
                "{}: {command} -> {rewritten}",
                shell.display()
            );
        }
    }
}
