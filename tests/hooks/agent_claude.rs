#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(version: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-agent-claude-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["home/.claude", "bin", "project"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let fake = root.join("bin/claude");
        fs::write(
            &fake,
            format!("#!/bin/sh\necho '{version} (Claude Code)'\n"),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        Self(root)
    }

    fn settings(&self) -> PathBuf {
        self.0.join("home/.claude/settings.json")
    }

    fn tessbit(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", self.0.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.0.join("bin").display()),
            )
            .current_dir(self.0.join("project"))
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.tessbit(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&fs::read(self.settings()).unwrap()).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn exe() -> String {
    let exe = env!("CARGO_BIN_EXE_tessbit");
    if exe
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./+-@%:,".contains(c))
    {
        exe.to_owned()
    } else {
        format!("'{}'", exe.replace('\'', r"'\''"))
    }
}

fn ours() -> Value {
    json!({"matcher": "Bash", "hooks": [{"type": "command", "command": format!("{} hook claude", exe())}]})
}

const USER_SETTINGS: &str = r#"{
  "model": "opus",
  "hooks": {
    "PreToolUse": [{"matcher": "Edit", "hooks": [{"type": "command", "command": "user-hook"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "notify"}]}]
  },
  "permissions": {"allow": ["Bash(npm test)"], "deny": ["Bash(rm:*)"]},
  "zLast": {"keep": [1, 2.50, true]}
}"#;

#[test]
fn registering_twice_adds_each_entry_once_and_keeps_user_settings() {
    let sandbox = Sandbox::new("2.1.352");
    fs::write(sandbox.settings(), USER_SETTINGS).unwrap();
    assert!(
        sandbox
            .ok(&["init", "--agent", "claude"])
            .contains("Registered the Claude Code hook")
    );
    assert!(
        sandbox
            .ok(&["init", "--agent", "claude"])
            .contains("already registered")
    );

    let hook = ours();
    let settings = sandbox.json();
    assert_eq!(settings["model"], "opus");
    assert_eq!(settings["zLast"], json!({"keep": [1, 2.5, true]}));
    assert_eq!(
        settings["hooks"]["PreToolUse"],
        json!([{"matcher": "Edit", "hooks": [{"type": "command", "command": "user-hook"}]}])
    );
    assert_eq!(settings["hooks"]["PostToolUse"], json!([hook]));
    assert_eq!(
        settings["hooks"]["Stop"][0]["hooks"][0]["command"],
        "notify"
    );
    assert_eq!(
        settings["permissions"],
        json!({"allow": ["Bash(npm test)"], "deny": ["Bash(rm:*)"]})
    );
    let text = fs::read_to_string(sandbox.settings()).unwrap();
    let positions: Vec<usize> = ["\"model\"", "\"hooks\"", "\"permissions\"", "\"zLast\""]
        .iter()
        .map(|key| text.find(key).unwrap())
        .collect();
    assert!(positions.is_sorted(), "{text}");
    assert!(text.contains("2.50"), "{text}");
}

#[test]
fn plain_init_leaves_agent_settings_alone() {
    let sandbox = Sandbox::new("2.1.352");
    sandbox.ok(&["init"]);
    assert!(!sandbox.settings().exists());
}

#[test]
fn unsupported_or_unreadable_settings_are_left_unchanged() {
    for (version, contents) in [
        ("2.1.120", USER_SETTINGS),
        ("not-a-version", USER_SETTINGS),
        ("2.1.352", "{"),
        ("2.1.352", "[]"),
        ("2.1.352", r#"{"hooks": "none"}"#),
        ("2.1.352", r#"{"hooks": {"PreToolUse": {}}}"#),
        ("2.1.352", r#"{"permissions": {"allow": "Bash"}}"#),
        ("2.1.352", r#"{"model": "a", "model": "b"}"#),
    ] {
        let sandbox = Sandbox::new(version);
        fs::write(sandbox.settings(), contents).unwrap();
        let output = sandbox.tessbit(&["init", "--agent", "claude"]);
        assert!(!output.status.success(), "{version} {contents}");
        assert_eq!(fs::read_to_string(sandbox.settings()).unwrap(), contents);
        assert!(!sandbox.0.join("home/.tessbit/agents/claude.json").exists());
    }
    let sandbox = Sandbox::new("2.1.352");
    fs::remove_file(sandbox.0.join("bin/claude")).unwrap();
    assert!(
        !sandbox
            .tessbit(&["init", "--agent", "claude"])
            .status
            .success()
    );
    assert!(!sandbox.settings().exists());
}

#[test]
fn a_missing_settings_file_is_created_and_a_symlink_is_followed() {
    let sandbox = Sandbox::new("2.1.352");
    sandbox.ok(&["init", "--agent", "claude"]);
    assert_eq!(sandbox.json()["hooks"]["PostToolUse"], json!([ours()]));

    let sandbox = Sandbox::new("2.1.352");
    let real = sandbox.0.join("dotfiles-settings.json");
    fs::write(&real, r#"{"model": "opus"}"#).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&real, sandbox.settings()).unwrap();
    sandbox.ok(&["init", "--agent", "claude"]);
    assert!(
        fs::symlink_metadata(sandbox.settings())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(sandbox.json()["model"], "opus");
    assert_eq!(
        fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn detach_removes_exactly_what_was_registered() {
    let sandbox = Sandbox::new("2.1.352");
    let user = USER_SETTINGS.replace(
        r#""Bash(npm test)""#,
        r#""Bash(npm test)", "Bash(tessbit recall:*)""#,
    );
    fs::write(sandbox.settings(), &user).unwrap();
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    assert!(
        sandbox
            .ok(&["detach", "--agent", "claude"])
            .contains("Removed 1 ")
    );
    let before: Value = serde_json::from_str(&user).unwrap();
    assert_eq!(sandbox.json(), before);
    assert!(
        sandbox
            .ok(&["detach", "--agent", "claude"])
            .contains("Removed 0 ")
    );
    assert_eq!(sandbox.json(), before);
    assert!(sandbox.0.join("home/.tessbit/tessbit.db").exists());
}

#[test]
fn store_registers_the_storing_hook_and_the_recall_rule() {
    let sandbox = Sandbox::new("2.1.352");
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    let exe = exe();
    let settings = sandbox.json();
    let hook = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": format!("{exe} hook claude --store")}]});
    assert_eq!(settings["hooks"], json!({"PostToolUse": [hook]}));
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["Bash(tessbit recall:*)"])
    );
    sandbox.ok(&["init", "--agent", "claude"]);
    let hook = ours();
    let settings = sandbox.json();
    assert_eq!(settings, json!({"hooks": {"PostToolUse": [hook]}}));
    assert!(
        sandbox
            .ok(&["detach", "--agent", "claude"])
            .contains("Removed 1 ")
    );
}

#[test]
fn detach_keeps_entries_changed_after_registration() {
    let sandbox = Sandbox::new("2.1.352");
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    let mut settings = sandbox.json();
    settings["hooks"]["PostToolUse"][0]["hooks"][0]["timeout"] = json!(5);
    fs::write(sandbox.settings(), serde_json::to_vec(&settings).unwrap()).unwrap();
    let output = sandbox.tessbit(&["detach", "--agent", "claude"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Removed 1 "));
    assert!(String::from_utf8_lossy(&output.stderr).contains("kept 1 "));
    let after = sandbox.json();
    assert_eq!(after["hooks"]["PostToolUse"][0]["hooks"][0]["timeout"], 5);
    assert!(after.get("permissions").is_none());
}

#[test]
fn edited_sections_keep_key_order_and_number_spelling() {
    let sandbox = Sandbox::new("2.1.352");
    let user = r#"{"permissions": {"deny": ["Bash(rm:*)"], "allow": ["Read"], "defaultMode": "default"},
"hooks": {"Stop": [{"hooks": [{"type": "command", "timeout": 1e2, "command": "x"}]}]}}"#;
    fs::write(sandbox.settings(), user).unwrap();
    sandbox.ok(&["init", "--agent", "claude"]);
    let text = fs::read_to_string(sandbox.settings()).unwrap();
    let order = |keys: &[&str]| {
        let at: Vec<usize> = keys.iter().map(|k| text.find(k).unwrap()).collect();
        assert!(at.is_sorted(), "{keys:?}\n{text}");
    };
    order(&[
        "\"permissions\"",
        "\"deny\"",
        "\"allow\"",
        "\"defaultMode\"",
        "\"hooks\"",
        "\"Stop\"",
        "\"PostToolUse\"",
    ]);
    order(&["\"type\"", "\"timeout\"", "\"command\": \"x\""]);
    assert!(text.contains("1e2"), "{text}");
}

#[test]
fn a_failed_settings_write_records_nothing() {
    let sandbox = Sandbox::new("2.1.352");
    let dir = sandbox.0.join("home/.claude");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let output = sandbox.tessbit(&["init", "--agent", "claude"]);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!output.status.success());
    let record = sandbox.0.join("home/.tessbit/agents/claude.json");
    assert!(!record.exists());
    assert!(!sandbox.settings().exists());
    let user = r#"{"permissions": {"allow": ["Bash(tessbit recall:*)"]}}"#;
    fs::write(sandbox.settings(), user).unwrap();
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    let recorded: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    assert_eq!(recorded.as_array().unwrap().len(), 1, "{recorded}");
    sandbox.ok(&["detach", "--agent", "claude"]);
    assert_eq!(sandbox.json(), serde_json::from_str::<Value>(user).unwrap());
}

#[test]
fn detach_edits_the_file_registered_and_ignores_an_empty_config_dir() {
    let sandbox = Sandbox::new("2.1.352");
    let alt = sandbox.0.join("alt");
    fs::create_dir(&alt).unwrap();
    let run = |args: &[&str], dir: Option<&std::path::Path>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
        command
            .args(args)
            .env_clear()
            .env("HOME", sandbox.0.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", sandbox.0.join("bin").display()),
            )
            .current_dir(sandbox.0.join("project"));
        if let Some(dir) = dir {
            command.env("CLAUDE_CONFIG_DIR", dir);
        }
        assert!(command.output().unwrap().status.success(), "{args:?}");
    };
    run(
        &["init", "--agent", "claude"],
        Some(std::path::Path::new("")),
    );
    assert!(sandbox.settings().exists());
    assert!(!sandbox.0.join("project/settings.json").exists());
    sandbox.ok(&["detach", "--agent", "claude"]);

    let user = r#"{"permissions": {"allow": ["Bash(tessbit recall:*)"]}}"#;
    fs::write(sandbox.settings(), user).unwrap();
    run(&["init", "--agent", "claude", "--store"], Some(&alt));
    sandbox.ok(&["detach", "--agent", "claude"]);
    assert_eq!(fs::read_to_string(sandbox.settings()).unwrap(), user);
    let alt_settings: Value =
        serde_json::from_slice(&fs::read(alt.join("settings.json")).unwrap()).unwrap();
    assert_eq!(alt_settings, json!({}));
}

#[test]
fn a_new_settings_file_is_private() {
    let sandbox = Sandbox::new("2.1.352");
    sandbox.ok(&["init", "--agent", "claude"]);
    assert_eq!(
        fs::metadata(sandbox.settings())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn registering_from_another_path_replaces_the_old_entries() {
    let sandbox = Sandbox::new("2.1.121");
    let old = sandbox.0.join("bin/old-tessbit");
    let copied = Command::new("cp")
        .arg(env!("CARGO_BIN_EXE_tessbit"))
        .arg(&old)
        .status()
        .unwrap();
    assert!(copied.success());
    let output = Command::new(&old)
        .args(["init", "--agent", "claude"])
        .env_clear()
        .env("HOME", sandbox.0.join("home"))
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", sandbox.0.join("bin").display()),
        )
        .current_dir(sandbox.0.join("project"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    sandbox.ok(&["init", "--agent", "claude"]);
    let hook = ours();
    let settings = sandbox.json();
    assert_eq!(settings, json!({"hooks": {"PostToolUse": [hook]}}));
    let removed = sandbox.ok(&["detach", "--agent", "claude"]);
    assert!(removed.contains("Removed 1 "), "{removed}");
    assert_eq!(sandbox.json(), json!({}));
}

#[test]
fn hook_registration_hook_runs_and_bit_changes_are_written_to_the_install_history() {
    let sandbox = Sandbox::new("2.1.200");
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    sandbox.ok(&["hook", "claude"]);
    sandbox.ok(&["hook", "codex"]);
    sandbox.ok(&["hook", "codex"]);
    sandbox.ok(&["bit", "disable", "compression.logs"]);
    sandbox.ok(&["detach", "--agent", "claude"]);
    let history = fs::read_to_string(sandbox.0.join("home/.tessbit/installs.jsonl")).unwrap();
    let entries: Vec<Value> = history
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let states: Vec<(&str, &Value, &Value)> = entries
        .iter()
        .map(|e| (e["event"].as_str().unwrap(), &e["claude"], &e["codex"]))
        .collect();
    let (on, off) = (json!({"store": true}), json!({"store": false}));
    assert_eq!(
        states,
        [
            ("init claude", &on, &Value::Null),
            ("hook codex", &on, &off),
            ("bit disable compression.logs", &on, &off),
            ("detach claude", &Value::Null, &off),
        ]
    );
    for entry in &entries {
        assert_eq!(entry["version"], env!("CARGO_PKG_VERSION"));
        assert!(!entry["commit"].as_str().unwrap().is_empty(), "{entry}");
        assert!(entry["at"].as_i64().unwrap() > 1_700_000_000, "{entry}");
    }
    assert!(entries[2]["scope"].as_str().is_some_and(|s| s.len() == 64));
}

#[test]
fn init_and_detach_recover_after_a_failed_record_write() {
    let sandbox = Sandbox::new("2.1.352");
    fs::write(sandbox.settings(), USER_SETTINGS).unwrap();
    let agents = sandbox.0.join("home/.tessbit/agents");
    fs::create_dir_all(&agents).unwrap();
    fs::set_permissions(&agents, fs::Permissions::from_mode(0o555)).unwrap();
    let output = sandbox.tessbit(&["init", "--agent", "claude"]);
    fs::set_permissions(&agents, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!output.status.success());
    let after_failure = fs::read_to_string(sandbox.settings()).unwrap();

    sandbox.ok(&["init", "--agent", "claude"]);
    assert_eq!(sandbox.json()["hooks"]["PostToolUse"], json!([ours()]));
    let removed = sandbox.ok(&["detach", "--agent", "claude"]);
    assert!(removed.contains("Removed 1 "), "{removed}");
    assert_eq!(
        sandbox.json(),
        serde_json::from_str::<Value>(USER_SETTINGS).unwrap()
    );
    assert_eq!(after_failure, USER_SETTINGS);
}

#[test]
fn a_failed_settings_write_keeps_the_earlier_record() {
    let sandbox = Sandbox::new("2.1.352");
    fs::write(sandbox.settings(), USER_SETTINGS).unwrap();
    sandbox.ok(&["init", "--agent", "claude"]);
    let record = sandbox.0.join("home/.tessbit/agents/claude.json");
    let before = fs::read_to_string(&record).unwrap();
    let dir = sandbox.0.join("home/.claude");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let output = sandbox.tessbit(&["init", "--agent", "claude", "--store"]);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!output.status.success());
    assert_eq!(fs::read_to_string(&record).unwrap(), before);
    let removed = sandbox.ok(&["detach", "--agent", "claude"]);
    assert!(removed.contains("Removed 1 "), "{removed}");
    assert_eq!(
        sandbox.json(),
        serde_json::from_str::<Value>(USER_SETTINGS).unwrap()
    );
}

#[test]
fn registering_again_removes_the_entries_an_older_version_added() {
    let sandbox = Sandbox::new("2.1.352");
    let exe = exe();
    let hook = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": format!("{exe} hook claude --store")}]});
    let allow = [
        "Bash(set -o pipefail)".to_owned(),
        format!("Bash({exe} filter:*)"),
        format!("Bash({exe} summarize --store:*)"),
        "Bash(tessbit recall:*)".to_owned(),
    ];
    let settings = json!({
        "hooks": {"PreToolUse": [hook], "PostToolUse": [hook]},
        "permissions": {"allow": allow}
    });
    fs::write(sandbox.settings(), settings.to_string()).unwrap();
    let path = sandbox.settings().canonicalize().unwrap();
    let mut record = vec![json!([path, 0, hook]), json!([path, 1, hook])];
    record.extend(allow.iter().map(|rule| json!([path, 2, rule])));
    let agents = sandbox.0.join("home/.tessbit/agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(agents.join("claude.json"), json!(record).to_string()).unwrap();
    sandbox.ok(&["init", "--agent", "claude", "--store"]);
    assert_eq!(
        sandbox.json(),
        json!({
            "hooks": {"PostToolUse": [hook]},
            "permissions": {"allow": ["Bash(tessbit recall:*)"]}
        })
    );
}
