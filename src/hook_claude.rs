//! Adapter for Claude Code Bash hooks.
//!
//! PostToolUse replaces the stdout of a command that exited 0. A nonzero exit
//! fires PostToolUseFailure instead, which cannot replace output, so PreToolUse
//! pipes commands through `tessbit filter` before they execute (#177), one
//! filter per pipeline with the mode for its program (#229, `segments`).
//!
//! Contract: https://code.claude.com/docs/en/hooks#posttooluse-decision-control
//! and https://code.claude.com/docs/en/hooks#pretooluse-decision-control
//! All-tool replacement was announced in Claude Code's 2.1.121 changelog:
//! https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md#21121
//! This does not establish that a particular installed client applies the result.
//! A call is recorded in stats once, and only when a replacement was emitted (#42).

use crate::segments::{self, Agent};
use futures_executor::block_on;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    env, fmt,
    io::{self, Read, Write},
    path::Path,
};
use tessbit::{Mode, Workspace};

// Bound both parsing and buffering. Larger envelopes are unsupported, not errors.
const MAX_EVENT_BYTES: u64 = 8 * 1024 * 1024;

// Preserve every response value verbatim, including nested/unknown values and
// numeric representations. Reject duplicate keys instead of choosing a value.
pub(crate) struct Object(pub(crate) BTreeMap<String, Box<RawValue>>);

impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Object;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with unique keys")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Object, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    if fields.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate field"));
                    }
                }
                Ok(Object(fields))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

impl Object {
    pub(crate) fn field<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        serde_json::from_str(self.0.get(key)?.get()).ok()
    }
}

struct BashOutput {
    stdout: String,
    fields: BTreeMap<String, Box<RawValue>>,
}

pub(crate) fn read(mut input: impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    input
        .by_ref()
        .take(MAX_EVENT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= MAX_EVENT_BYTES).then_some(bytes))
}

pub(crate) fn bash_event(bytes: &[u8], name: &str) -> Option<Object> {
    let event: Object = serde_json::from_slice(bytes).ok()?;
    (event.field::<String>("hook_event_name")? == name
        && event.field::<String>("tool_name")? == "Bash")
        .then_some(event)
}

/// `exe` as one shell word, quoted only when needed; `None` when not UTF-8.
pub(crate) fn shell_path(exe: &Path) -> Option<String> {
    let exe = exe.to_str()?;
    Some(
        if exe
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./+-@%:,".contains(c))
        {
            exe.to_owned()
        } else {
            format!("'{}'", exe.replace('\'', r"'\''"))
        },
    )
}

/// The PreToolUse instruction that pipes each pipeline of a Bash command
/// through the `tessbit filter` mode for its program (#229), keeping every
/// other input field verbatim. Each original command stays its own pipeline
/// stage, so Claude Code still matches its allow, ask and deny rules against it.
fn wrap(bytes: &[u8], stem: &str) -> Option<Vec<u8>> {
    let event = bash_event(bytes, "PreToolUse")?;
    let mut input: Object = event.field("tool_input")?;
    let command = input.field::<String>("command")?;
    let foreground = !input.0.contains_key("run_in_background")
        || input.field::<bool>("run_in_background") == Some(false);
    if !foreground {
        return None;
    }
    let command = segments::rewrite(&command, stem, Agent::Claude)?;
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
        updated_input: BTreeMap<String, Box<RawValue>>,
    }
    let mut json = serde_json::to_vec(&Response {
        hook_specific_output: Rewrite {
            hook_event_name: "PreToolUse",
            updated_input: input.0,
        },
    })
    .ok()?;
    json.push(b'\n');
    Some(json)
}

impl BashOutput {
    /// `stem` marks commands `wrap` already piped through `tessbit filter`,
    /// which filtered and recorded them.
    fn parse(bytes: &[u8], stem: &str) -> Option<Self> {
        let event = bash_event(bytes, "PostToolUse")?;
        if event
            .field::<Object>("tool_input")
            .and_then(|input| input.field::<String>("command"))
            .is_some_and(|command| command.contains(stem.trim_start()))
        {
            return None;
        }
        let response: Object = event.field("tool_response")?;
        let stdout = response.field::<String>("stdout")?;
        response.field::<String>("stderr")?;
        response.field::<bool>("interrupted")?;
        if response.field::<bool>("isImage")? || stdout.contains('\0') {
            return None;
        }
        Some(Self {
            stdout,
            fields: response.0,
        })
    }

    /// Returns whether a replacement instruction was written.
    fn write_replacement(mut self, bytes: Vec<u8>, mut output: impl Write) -> io::Result<bool> {
        if bytes.len() >= self.stdout.len() {
            return Ok(false);
        }
        let Ok(stdout) = String::from_utf8(bytes) else {
            return Ok(false);
        };
        if stdout.contains('\0') {
            return Ok(false);
        }
        self.fields
            .insert("stdout".into(), serde_json::value::to_raw_value(&stdout)?);

        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Response {
            hook_specific_output: Replacement,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Replacement {
            hook_event_name: &'static str,
            updated_tool_output: BTreeMap<String, Box<RawValue>>,
        }
        // Serialize before the first write so malformed/unsupported input never
        // emits a partial replacement instruction.
        let json = serde_json::to_vec(&Response {
            hook_specific_output: Replacement {
                hook_event_name: "PostToolUse",
                updated_tool_output: self.fields,
            },
        })?;
        output.write_all(&json)?;
        output.write_all(b"\n")?;
        output.flush()?;
        Ok(true)
    }
}

/// Emit one rewrite or replacement object, or nothing when the event cannot be
/// shortened. Never execute the Bash command or install hooks.
pub fn run(workspace: &Workspace, input: impl Read, mut output: impl Write) -> tessbit::Result<()> {
    let Some(bytes) = read(input)? else {
        return Ok(());
    };
    let Some(stem) = segments::filter_stem(&env::current_exe()?) else {
        return Ok(());
    };
    if let Some(json) = wrap(&bytes, &stem) {
        output.write_all(&json)?;
        output.flush()?;
        return Ok(());
    }
    let Some(response) = BashOutput::parse(&bytes, &stem) else {
        return Ok(());
    };
    let mut filtered = Vec::new();
    let measured = crate::policy(workspace).filter_with(
        Mode::Logs,
        response.stdout.as_bytes(),
        &mut filtered,
        tessbit::filter,
    )?;
    // The replacement is already written; a stats failure must not affect it.
    if response.write_replacement(filtered, output)?
        && let Err(err) = block_on(workspace.record(Mode::Logs, measured))
    {
        eprintln!("tessbit: statistics unavailable: {err}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const STEM: &str = " | /opt/tessbit filter --mode ";
    const SUFFIX: &str = " | /opt/tessbit filter --mode logs --pipeline";

    fn parse(bytes: &[u8]) -> Option<BashOutput> {
        BashOutput::parse(bytes, STEM)
    }

    fn event() -> Value {
        json!({
            "session_id": "synthetic-session", "hook_event_name": "PostToolUse",
            "tool_name": "Bash", "tool_use_id": "synthetic-tool",
            "tool_input": {"command": "never execute this command"},
            "tool_response": {
                "stdout": "repeated build line\n".repeat(4),
                "stderr": "failure remains visible\n", "interrupted": true,
                "isImage": false, "exitCode": 17, "signal": "SIGTERM",
                "unknown": {"nested": [null, false, {"stdout": "untouched"}]}
            }
        })
    }

    #[test]
    fn logs_bit_changes_only_top_level_stdout() {
        let input = event();
        let response = parse(&serde_json::to_vec(&input).unwrap()).unwrap();
        let mut filtered = Vec::new();
        tessbit::filter(Mode::Logs, response.stdout.as_bytes(), &mut filtered).unwrap();
        let mut output = Vec::new();
        response.write_replacement(filtered, &mut output).unwrap();
        let result: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(result["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let mut expected = input["tool_response"].clone();
        expected["stdout"] = json!("repeated build line ×4\n");
        assert_eq!(result["hookSpecificOutput"]["updatedToolOutput"], expected);
        assert_eq!(result.as_object().unwrap().len(), 1);
    }

    #[test]
    fn unsupported_events_and_response_shapes_are_passed_through() {
        let input = event();
        for (field, value) in [
            ("hook_event_name", json!("PreToolUse")),
            ("hook_event_name", Value::Null),
            ("tool_name", json!("Read")),
            ("tool_name", json!("mcp__example__Bash")),
            ("tool_response", json!("plain output")),
            ("tool_response", json!([{"stdout": "text"}])),
        ] {
            let mut candidate = input.clone();
            candidate[field] = value;
            assert!(parse(&serde_json::to_vec(&candidate).unwrap()).is_none());
        }
        for field in ["stdout", "stderr", "interrupted", "isImage"] {
            for value in [Value::Null, json!({}), json!([])] {
                let mut candidate = input.clone();
                candidate["tool_response"][field] = value;
                assert!(parse(&serde_json::to_vec(&candidate).unwrap()).is_none());
            }
            let mut candidate = input.clone();
            candidate["tool_response"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(parse(&serde_json::to_vec(&candidate).unwrap()).is_none());
        }
    }

    #[test]
    fn images_and_nul_stdout_are_unsupported() {
        for (field, value) in [("isImage", json!(true)), ("stdout", json!("\0binary"))] {
            let mut input = event();
            input["tool_response"][field] = value;
            assert!(parse(&serde_json::to_vec(&input).unwrap()).is_none());
        }
    }

    #[test]
    fn malformed_ambiguous_and_non_utf8_json_are_unsupported() {
        for input in [
            &b""[..], b"{", b"null", b"[]", b"{} {}", b"\xff",
            br#"{"tool_name":"Bash","tool_name":"Read"}"#,
            br#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":{"stdout":"x","stdout":"y","stderr":"","interrupted":false,"isImage":false}}"#,
        ] {
            assert!(parse(input).is_none());
        }
    }

    #[test]
    fn unknown_numbers_and_nested_fields_are_preserved_verbatim() {
        let input = br#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":{"stdout":"long line\nlong line\n","stderr":"","interrupted":false,"isImage":false,"exit_code":-1,"future":{"large":123456789012345678901234567890,"precise":1.23000e+99,"duplicates":{"x":1,"x":2}}}}"#;
        let response = parse(input).unwrap();
        let original = response.fields["future"].get().to_owned();
        let mut output = Vec::new();
        response
            .write_replacement("long line ×2\n".as_bytes().to_vec(), &mut output)
            .unwrap();
        let root: Object = serde_json::from_slice(&output).unwrap();
        let hook: Object = root.field("hookSpecificOutput").unwrap();
        let updated: Object = hook.field("updatedToolOutput").unwrap();
        assert_eq!(updated.0["future"].get(), original);
        assert_eq!(updated.field::<i32>("exit_code"), Some(-1));
    }

    #[test]
    fn unchanged_larger_and_non_text_output_emit_nothing() {
        let input = serde_json::to_vec(&event()).unwrap();
        for bytes in [
            parse(&input).unwrap().stdout.into_bytes(),
            vec![b'x'; input.len()],
            vec![0xff],
            vec![0],
        ] {
            let mut output = Vec::new();
            parse(&input)
                .unwrap()
                .write_replacement(bytes, &mut output)
                .unwrap();
            assert!(output.is_empty());
        }
    }

    #[test]
    fn policy_pass_output_emits_no_instruction() {
        // TB-15's disabled path copies the original stdout without invoking the
        // enabled filter. Verify the adapter's observable response to that pass.
        let input = serde_json::to_vec(&event()).unwrap();
        let response = parse(&input).unwrap();
        let mut passed = Vec::new();
        tessbit::filter(Mode::Pass, response.stdout.as_bytes(), &mut passed).unwrap();
        let mut output = Vec::new();
        response.write_replacement(passed, &mut output).unwrap();
        assert!(output.is_empty());
    }

    #[test]
    fn oversized_input_emits_no_instruction() {
        let input = io::repeat(b' ').take(MAX_EVENT_BYTES + 1);
        assert!(read(input).unwrap().is_none());
    }

    fn pre(command: &str) -> Value {
        json!({
            "session_id": "synthetic-session", "hook_event_name": "PreToolUse",
            "tool_name": "Bash", "cwd": "/", "permission_mode": "default",
            "tool_input": {
                "command": command, "description": "kept", "timeout": 120000,
                "future": {"large": 1, "nested": [null]}
            }
        })
    }

    fn wrapped(event: &Value) -> Option<Value> {
        wrap(&serde_json::to_vec(event).unwrap(), STEM)
            .map(|json| serde_json::from_slice(&json).unwrap())
    }

    #[test]
    fn simple_commands_pipe_through_tessbit_with_other_input_kept() {
        let event = pre("RUST_LOG=1 cargo test -k 'a b' \"$HOME\" ~/x *.rs 2>&1  ");
        let mut expected = event["tool_input"].clone();
        expected["command"] = json!(format!(
            "set -o pipefail; RUST_LOG=1 cargo test -k 'a b' \"$HOME\" ~/x *.rs 2>&1{SUFFIX}"
        ));
        assert_eq!(
            wrapped(&event).unwrap(),
            json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": expected}})
        );
        assert_eq!(
            wrapped(&pre("./gradlew test")).unwrap()["hookSpecificOutput"]["updatedInput"]["command"],
            format!("set -o pipefail; ./gradlew test 2>&1{SUFFIX}")
        );
        let mut foreground = pre("a");
        foreground["tool_input"]["run_in_background"] = json!(false);
        assert!(wrapped(&foreground).is_some());
    }

    #[test]
    fn commands_whose_meaning_depends_on_the_shell_are_left_alone() {
        for command in [
            "a | b",
            "a | head -3",
            "a && b",
            "a || b",
            "a; b",
            "a &",
            "a &> out",
            "a $(b)",
            "a `b`",
            "(a)",
            "a\nb",
            "a # note",
            "cd /tmp",
            "export A=1",
            "source x",
            "set -e",
            "A=1",
            "",
            "   ",
            &format!("a{SUFFIX}"),
            "a > /dev/null",
            "a > out 2>&1",
            "a 2> err",
            "a < in",
            "a2>&1",
            "a \\",
            "\\cd /tmp",
            "'cd' /tmp",
            "command cd /tmp",
            "chdir /tmp",
            "noglob cd /tmp",
            "time cd /usr",
            "A=1 time cd /usr",
        ] {
            assert!(wrapped(&pre(command)).is_none(), "{command:?}");
        }
        for value in [json!(true), json!("true"), Value::Null] {
            let mut background = pre("a");
            background["tool_input"]["run_in_background"] = value;
            assert!(wrapped(&background).is_none());
        }
        for (field, value) in [
            ("hook_event_name", json!("PostToolUse")),
            ("tool_name", json!("Read")),
            ("tool_input", json!("a")),
        ] {
            let mut event = pre("a");
            event[field] = value;
            assert!(wrapped(&event).is_none(), "{field}");
        }
    }

    #[test]
    fn wrapped_commands_are_not_filtered_twice() {
        let mut input = event();
        input["tool_input"]["command"] = json!(format!("set -o pipefail; cargo test{SUFFIX}"));
        assert!(parse(&serde_json::to_vec(&input).unwrap()).is_none());
    }

    #[test]
    fn compound_commands_get_one_filter_per_pipeline() {
        assert_eq!(
            wrapped(&pre("cd /r && git status && git diff")).unwrap()["hookSpecificOutput"]["updatedInput"]
                ["command"],
            format!(
                "set -o pipefail; cd /r && git status 2>&1{STEM}git-status --pipeline && git diff 2>&1{STEM}diff --pipeline"
            )
        );
        let mut input = event();
        input["tool_input"]["command"] =
            json!(format!("cd /r && git diff | head -9{STEM}diff --pipeline"));
        assert!(parse(&serde_json::to_vec(&input).unwrap()).is_none());
    }

    #[test]
    fn the_binary_path_is_quoted_only_when_needed() {
        assert_eq!(
            segments::filter_stem(Path::new("/opt/tessbit")).unwrap(),
            STEM
        );
        assert_eq!(
            segments::filter_stem(Path::new("/a b/it's/tessbit")).unwrap(),
            r" | '/a b/it'\''s/tessbit' filter --mode "
        );
    }
}
