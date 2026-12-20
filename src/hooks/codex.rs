use super::segments::{self, Agent};
use super::shared::{Object, bash_event, read, session};
use serde::Serialize;
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    env,
    io::{Read, Write},
};

fn wrap(bytes: &[u8], stem: &str, store: bool, login_shell: Option<&str>) -> Option<Vec<u8>> {
    if !matches!(login_shell, Some("bash" | "zsh")) || stem.contains('\'') {
        return None;
    }
    let event = bash_event(bytes, "PreToolUse")?;
    if event.0.contains_key("tool_target_is_remote")
        && event.field::<bool>("tool_target_is_remote") != Some(false)
    {
        return None;
    }
    let mut input: Object = event.field("tool_input")?;
    let command = segments::rewrite(
        input.field::<String>("command")?.trim(),
        stem,
        Agent::Codex,
        store,
        session(&event).as_deref(),
    )?;
    input.0.insert(
        "command".into(),
        serde_json::value::to_raw_value(&command).ok()?,
    );

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Response {
        hook_specific_output: Rewrite,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Rewrite {
        hook_event_name: &'static str,
        permission_decision: &'static str,
        updated_input: BTreeMap<String, Box<RawValue>>,
    }
    let mut json = serde_json::to_vec(&Response {
        hook_specific_output: Rewrite {
            hook_event_name: "PreToolUse",
            permission_decision: "allow",
            updated_input: input.0,
        },
    })
    .ok()?;
    json.push(b'\n');
    Some(json)
}

fn login_shell() -> Option<String> {
    #[cfg(unix)]
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() || (*entry).pw_shell.is_null() {
            return None;
        }
        let shell = std::ffi::CStr::from_ptr((*entry).pw_shell).to_str().ok()?;
        Some(shell.rsplit('/').next()?.to_owned())
    }
    #[cfg(not(unix))]
    None
}

pub fn run(store: bool, input: impl Read, mut output: impl Write) -> tessbit::Result<()> {
    let Some(bytes) = read(input)? else {
        return Ok(());
    };
    let Some(stem) = segments::stem(&env::current_exe()?) else {
        return Ok(());
    };
    if let Some(json) = wrap(&bytes, &stem, store, login_shell().as_deref()) {
        output.write_all(&json)?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const STEM: &str = " | /opt/tessbit ";
    const SUFFIX: &str = " | /opt/tessbit filter --mode logs --pipeline";

    fn pre(command: &str) -> Value {
        json!({
            "session_id": "s", "turn_id": "t", "hook_event_name": "PreToolUse",
            "tool_name": "Bash", "tool_use_id": "u", "cwd": "/w",
            "permission_mode": "default", "model": "m",
            "tool_input": {"command": command, "future": {"large": 1}}
        })
    }

    fn wrapped(event: &Value, shell: Option<&str>) -> Option<Value> {
        wrap(&serde_json::to_vec(event).unwrap(), STEM, false, shell)
            .map(|json| serde_json::from_slice(&json).unwrap())
    }

    #[test]
    fn exact_cargo_test_is_piped_through_tessbit_with_other_input_kept() {
        for (command, shell) in [("cargo test", "zsh"), ("  cargo test\n", "bash")] {
            assert_eq!(
                wrapped(&pre(command), Some(shell)).unwrap(),
                json!({"hookSpecificOutput": {
                    "hookEventName": "PreToolUse", "permissionDecision": "allow",
                    "updatedInput": {
                        "command": format!("set -o pipefail; cargo test{SUFFIX}"),
                        "future": {"large": 1}
                    }
                }})
            );
        }
    }

    #[test]
    fn plain_compound_scripts_get_one_filter_per_pipeline() {
        assert_eq!(
            wrapped(
                &pre("cd /w && git status && rg -n x src | head -20"),
                Some("zsh")
            )
            .unwrap()["hookSpecificOutput"]["updatedInput"]["command"],
            format!(
                "cd /w && git status && rg -n x src | head -20{STEM}filter --mode matches --pipeline"
            )
        );
    }

    #[test]
    fn a_local_target_is_rewritten() {
        let mut event = pre("cargo test");
        event["tool_target_is_remote"] = json!(false);
        assert!(wrapped(&event, Some("zsh")).is_some());
    }

    #[test]
    fn anything_else_is_left_unchanged() {
        for command in [
            "cargo test --release",
            "cargo test 2>&1",
            "cargo test | tail",
            "cargo build",
            "npm test",
            "cat a; cat b",
            "grep x src > out",
            "",
            &format!("set -o pipefail; cargo test{SUFFIX}"),
        ] {
            assert!(wrapped(&pre(command), Some("zsh")).is_none(), "{command:?}");
        }
        for shell in [None, Some("fish"), Some("sh"), Some("nu")] {
            assert!(wrapped(&pre("cargo test"), shell).is_none(), "{shell:?}");
        }
        for (field, value) in [
            ("tool_target_is_remote", json!(true)),
            ("tool_target_is_remote", json!("false")),
            ("hook_event_name", json!("PostToolUse")),
            ("tool_name", json!("apply_patch")),
            ("tool_input", json!("cargo test")),
            ("tool_input", json!({"command": ["cargo", "test"]})),
        ] {
            let mut event = pre("cargo test");
            event[field] = value;
            assert!(wrapped(&event, Some("zsh")).is_none(), "{field}");
        }
        let quoted = wrap(
            &serde_json::to_vec(&pre("cargo test")).unwrap(),
            " | '/a b/tessbit' ",
            false,
            Some("zsh"),
        );
        assert!(quoted.is_none());
    }
}
