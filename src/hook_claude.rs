//! Adapter for already-executed Claude Code PostToolUse Bash results.
//!
//! Contract: https://code.claude.com/docs/en/hooks#posttooluse-decision-control
//! All-tool replacement was announced in Claude Code's 2.1.121 changelog:
//! https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md#21121
//! This does not establish that a particular installed client applies the result.
//! A call is recorded in stats once, and only when a replacement was emitted (#42).

use futures_executor::block_on;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    fmt,
    io::{self, Read, Write},
};
use tessbit::{Mode, Workspace};

// Bound both parsing and buffering. Larger envelopes are unsupported, not errors.
const MAX_EVENT_BYTES: u64 = 8 * 1024 * 1024;

// Preserve every response value verbatim, including nested/unknown values and
// numeric representations. Reject duplicate keys instead of choosing a value.
struct Object(BTreeMap<String, Box<RawValue>>);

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
    fn field<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        serde_json::from_str(self.0.get(key)?.get()).ok()
    }
}

struct BashOutput {
    stdout: String,
    fields: BTreeMap<String, Box<RawValue>>,
}

impl BashOutput {
    fn read(mut input: impl Read) -> io::Result<Option<Self>> {
        let mut bytes = Vec::new();
        input
            .by_ref()
            .take(MAX_EVENT_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_EVENT_BYTES {
            return Ok(None);
        }
        Ok(Self::parse(&bytes))
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let event: Object = serde_json::from_slice(bytes).ok()?;
        if event.field::<String>("hook_event_name")?.as_str() != "PostToolUse"
            || event.field::<String>("tool_name")?.as_str() != "Bash"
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

/// Emit one replacement object, or nothing when the event cannot be shortened.
/// Never execute the Bash command or install hooks.
pub fn run(workspace: &Workspace, input: impl Read, output: impl Write) -> tessbit::Result<()> {
    let Some(response) = BashOutput::read(input)? else {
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
        let response = BashOutput::parse(&serde_json::to_vec(&input).unwrap()).unwrap();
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
            assert!(BashOutput::parse(&serde_json::to_vec(&candidate).unwrap()).is_none());
        }
        for field in ["stdout", "stderr", "interrupted", "isImage"] {
            for value in [Value::Null, json!({}), json!([])] {
                let mut candidate = input.clone();
                candidate["tool_response"][field] = value;
                assert!(BashOutput::parse(&serde_json::to_vec(&candidate).unwrap()).is_none());
            }
            let mut candidate = input.clone();
            candidate["tool_response"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(BashOutput::parse(&serde_json::to_vec(&candidate).unwrap()).is_none());
        }
    }

    #[test]
    fn images_and_nul_stdout_are_unsupported() {
        for (field, value) in [("isImage", json!(true)), ("stdout", json!("\0binary"))] {
            let mut input = event();
            input["tool_response"][field] = value;
            assert!(BashOutput::parse(&serde_json::to_vec(&input).unwrap()).is_none());
        }
    }

    #[test]
    fn malformed_ambiguous_and_non_utf8_json_are_unsupported() {
        for input in [
            &b""[..], b"{", b"null", b"[]", b"{} {}", b"\xff",
            br#"{"tool_name":"Bash","tool_name":"Read"}"#,
            br#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":{"stdout":"x","stdout":"y","stderr":"","interrupted":false,"isImage":false}}"#,
        ] {
            assert!(BashOutput::parse(input).is_none());
        }
    }

    #[test]
    fn unknown_numbers_and_nested_fields_are_preserved_verbatim() {
        let input = br#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":{"stdout":"long line\nlong line\n","stderr":"","interrupted":false,"isImage":false,"exit_code":-1,"future":{"large":123456789012345678901234567890,"precise":1.23000e+99,"duplicates":{"x":1,"x":2}}}}"#;
        let response = BashOutput::parse(input).unwrap();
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
            BashOutput::parse(&input).unwrap().stdout.into_bytes(),
            vec![b'x'; input.len()],
            vec![0xff],
            vec![0],
        ] {
            let mut output = Vec::new();
            BashOutput::parse(&input)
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
        let response = BashOutput::parse(&input).unwrap();
        let mut passed = Vec::new();
        tessbit::filter(Mode::Pass, response.stdout.as_bytes(), &mut passed).unwrap();
        let mut output = Vec::new();
        response.write_replacement(passed, &mut output).unwrap();
        assert!(output.is_empty());
    }

    #[test]
    fn oversized_input_emits_no_instruction() {
        let input = io::repeat(b' ').take(MAX_EVENT_BYTES + 1);
        assert!(BashOutput::read(input).unwrap().is_none());
    }
}
