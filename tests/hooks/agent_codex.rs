#![cfg(unix)]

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
            "tessbit-agent-codex-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["home/.codex", "home/.claude", "bin", "project"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let fake = root.join("bin/codex");
        fs::write(&fake, format!("#!/bin/sh\necho 'codex-cli {version}'\n")).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        Self(root)
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    fn hooks(&self) -> PathBuf {
        self.path("home/.codex/hooks.json")
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap()
    }

    fn tessbit_with(&self, args: &[&str], env: &[(&str, PathBuf)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.path("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .current_dir(self.path("project"));
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.tessbit_with(args, &[]);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const USER_HOOKS: &str = r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "^Bash$",
        "hooks": [{ "type": "command", "command": "python3 ~/guard.py", "timeout": 30 }]
      }
    ],
    "PostToolUse": [
      { "hooks": [{ "type": "command", "command": "~/log.sh" }] }
    ]
  },
  "zeta": 1e2
}
"#;

fn registered() -> String {
    let exe = env!("CARGO_BIN_EXE_tessbit");
    format!(
        r#"{{
  "hooks": {{
    "PreToolUse": [
      {{
        "matcher": "^Bash$",
        "hooks": [
          {{
            "type": "command",
            "command": "python3 ~/guard.py",
            "timeout": 30
          }}
        ]
      }},
      {{
        "hooks": [
          {{
            "command": "{exe} hook codex",
            "type": "command"
          }}
        ],
        "matcher": "Bash"
      }}
    ],
    "PostToolUse": [
      {{
        "hooks": [
          {{
            "type": "command",
            "command": "~/log.sh"
          }}
        ]
      }}
    ]
  }},
  "zeta": 1e2
}}
"#
    )
}

const UNTOUCHED: [(&str, &str); 3] = [
    (
        "home/.codex/config.toml",
        "model = \"gpt-5\"\n\n[hooks.state]\n",
    ),
    (
        "home/.codex/auth.json",
        "{\"OPENAI_API_KEY\":\"sk-test\"}\n",
    ),
    ("home/.claude/settings.json", "{\"model\":\"opus\"}\n"),
];

fn write_untouched(sandbox: &Sandbox) {
    for (path, text) in UNTOUCHED {
        fs::write(sandbox.path(path), text).unwrap();
    }
}

fn assert_untouched(sandbox: &Sandbox) {
    for (path, text) in UNTOUCHED {
        assert_eq!(sandbox.read(path), text, "{path}");
    }
}

#[test]
fn registering_twice_adds_one_hook_and_keeps_everything_else() {
    let sandbox = Sandbox::new("0.179.0");
    fs::write(sandbox.hooks(), USER_HOOKS).unwrap();
    write_untouched(&sandbox);

    let first = sandbox.ok(&["init", "--agent", "codex"]);
    assert!(first.contains("Registered the Codex hook in"), "{first}");
    assert!(first.contains("review it in /hooks"), "{first}");
    assert_eq!(sandbox.read("home/.codex/hooks.json"), registered());

    let second = sandbox.ok(&["init", "--agent", "codex"]);
    assert!(second.contains("already registered"), "{second}");
    assert_eq!(sandbox.read("home/.codex/hooks.json"), registered());
    assert_untouched(&sandbox);
}

#[test]
fn plain_init_and_refusals_leave_codex_files_alone() {
    let sandbox = Sandbox::new("0.179.0");
    write_untouched(&sandbox);
    sandbox.ok(&["init"]);
    assert!(!sandbox.hooks().exists());

    let old = Sandbox::new("0.178.9");
    fs::write(old.hooks(), USER_HOOKS).unwrap();
    let output = old.tessbit_with(&["init", "--agent", "codex"], &[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("0.179.0 or newer"));
    assert_eq!(old.read("home/.codex/hooks.json"), USER_HOOKS);

    for broken in ["{\"hooks\": [", "{\"hooks\": {\"PreToolUse\": {}}}", "[]"] {
        fs::write(sandbox.hooks(), broken).unwrap();
        let output = sandbox.tessbit_with(&["init", "--agent", "codex"], &[]);
        assert!(!output.status.success(), "{broken}");
        assert_eq!(sandbox.read("home/.codex/hooks.json"), broken);
    }
    assert!(!sandbox.path("home/.tessbit/agents/codex.json").exists());
    assert_untouched(&sandbox);
}

#[test]
fn detach_removes_only_the_registered_hook() {
    let sandbox = Sandbox::new("0.179.0");
    fs::write(sandbox.hooks(), USER_HOOKS).unwrap();
    sandbox.ok(&["init", "--agent", "codex"]);

    let removed = sandbox.ok(&["detach", "--agent", "codex"]);
    assert!(removed.contains("Removed 1 Codex entries"), "{removed}");
    let after: serde_json::Value =
        serde_json::from_str(&sandbox.read("home/.codex/hooks.json")).unwrap();
    let before: serde_json::Value = serde_json::from_str(USER_HOOKS).unwrap();
    assert_eq!(after, before);
    let again = sandbox.ok(&["detach", "--agent", "codex"]);
    assert!(again.contains("Removed 0 Codex entries"), "{again}");
}

#[test]
fn codex_home_is_respected() {
    let sandbox = Sandbox::new("0.179.0");
    let custom = sandbox.path("custom-codex");
    fs::create_dir_all(&custom).unwrap();
    let env = [("CODEX_HOME", custom.clone())];
    let output = sandbox.tessbit_with(&["init", "--agent", "codex"], &env);
    assert!(output.status.success(), "{output:?}");
    assert!(custom.join("hooks.json").exists());
    assert!(!sandbox.hooks().exists());

    let output = sandbox.tessbit_with(&["detach", "--agent", "codex"], &[]);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Removed 1"));
    assert!(
        !sandbox
            .read("custom-codex/hooks.json")
            .contains("hook codex")
    );
}

#[test]
fn registering_from_another_path_replaces_the_old_hook() {
    let sandbox = Sandbox::new("0.179.0");
    fs::write(sandbox.hooks(), USER_HOOKS).unwrap();
    let old = sandbox.path("bin/old-tessbit");
    let copied = Command::new("cp")
        .arg(env!("CARGO_BIN_EXE_tessbit"))
        .arg(&old)
        .status()
        .unwrap();
    assert!(copied.success());
    let output = Command::new(&old)
        .args(["init", "--agent", "codex"])
        .env_clear()
        .env("HOME", sandbox.path("home"))
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", sandbox.path("bin").display()),
        )
        .current_dir(sandbox.path("project"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        sandbox
            .read("home/.codex/hooks.json")
            .contains("old-tessbit hook codex")
    );

    let mut hooks: serde_json::Value =
        serde_json::from_str(&sandbox.read("home/.codex/hooks.json")).unwrap();
    let guard =
        serde_json::json!({"hooks": [{"type": "command", "command": "/usr/local/bin/guard"}]});
    hooks["hooks"]["PreToolUse"]
        .as_array_mut()
        .unwrap()
        .push(guard.clone());
    fs::write(sandbox.hooks(), hooks.to_string()).unwrap();

    sandbox.ok(&["init", "--agent", "codex"]);
    let hooks: serde_json::Value =
        serde_json::from_str(&sandbox.read("home/.codex/hooks.json")).unwrap();
    let pre = hooks["hooks"]["PreToolUse"].as_array().unwrap();
    let exe = env!("CARGO_BIN_EXE_tessbit");
    assert_eq!(pre.len(), 3);
    assert_eq!(pre[0]["matcher"], "^Bash$");
    assert_eq!(
        pre[1]["hooks"][0]["command"],
        format!("{exe} hook codex").as_str()
    );
    assert_eq!(pre[2], guard);

    let removed = sandbox.ok(&["detach", "--agent", "codex"]);
    assert!(removed.contains("Removed 1 Codex entries"), "{removed}");
    assert!(removed.contains("/hooks"), "{removed}");
    assert!(
        !sandbox
            .read("home/.codex/hooks.json")
            .contains("hook codex")
    );
    let again = sandbox.ok(&["detach", "--agent", "codex"]);
    assert!(again.contains("Removed 0"), "{again}");
}

#[test]
fn codex_home_is_resolved_before_it_is_recorded() {
    let sandbox = Sandbox::new("0.179.0");
    fs::create_dir_all(sandbox.path("project/rel")).unwrap();
    std::os::unix::fs::symlink(sandbox.path("project/rel"), sandbox.path("link")).unwrap();

    let relative = [("CODEX_HOME", PathBuf::from("rel"))];
    assert!(
        sandbox
            .tessbit_with(&["init", "--agent", "codex"], &relative)
            .status
            .success()
    );
    let linked = [("CODEX_HOME", sandbox.path("link"))];
    let output = sandbox.tessbit_with(&["init", "--agent", "codex"], &linked);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("already registered"),
        "{output:?}"
    );

    let output = Command::new(env!("CARGO_BIN_EXE_tessbit"))
        .args(["detach", "--agent", "codex"])
        .env_clear()
        .env("HOME", sandbox.path("home"))
        .current_dir(sandbox.path("home"))
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Removed 1"),
        "{output:?}"
    );
    assert!(
        !sandbox
            .read("project/rel/hooks.json")
            .contains("hook codex")
    );

    let missing = [("CODEX_HOME", sandbox.path("nope"))];
    let output = sandbox.tessbit_with(&["init", "--agent", "codex"], &missing);
    assert!(!output.status.success());
    assert!(!sandbox.path("nope").exists());
}

#[test]
fn a_prerelease_version_is_accepted() {
    let sandbox = Sandbox::new("0.180.0-alpha.2");
    sandbox.ok(&["init", "--agent", "codex"]);
    assert!(sandbox.hooks().exists());
}

#[test]
fn init_and_detach_recover_after_a_failed_record_write() {
    let sandbox = Sandbox::new("0.179.0");
    fs::write(sandbox.hooks(), USER_HOOKS).unwrap();
    let agents = sandbox.path("home/.tessbit/agents");
    fs::create_dir_all(&agents).unwrap();
    fs::set_permissions(&agents, fs::Permissions::from_mode(0o555)).unwrap();
    let output = sandbox.tessbit_with(&["init", "--agent", "codex"], &[]);
    fs::set_permissions(&agents, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!output.status.success());
    let after_failure = sandbox.read("home/.codex/hooks.json");

    sandbox.ok(&["init", "--agent", "codex"]);
    assert_eq!(sandbox.read("home/.codex/hooks.json"), registered());
    let removed = sandbox.ok(&["detach", "--agent", "codex"]);
    assert!(removed.contains("Removed 1 Codex entries"), "{removed}");
    let after: serde_json::Value =
        serde_json::from_str(&sandbox.read("home/.codex/hooks.json")).unwrap();
    let before: serde_json::Value = serde_json::from_str(USER_HOOKS).unwrap();
    assert_eq!(after, before);
    assert_eq!(after_failure, USER_HOOKS);
}
