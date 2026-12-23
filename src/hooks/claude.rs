use super::rewrite;
use super::route::{block_modes, reads_file};
use super::shared::{Object, bash_event, read, session};
use crate::shrink;
use serde::Serialize;
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Write},
    path::PathBuf,
};
use tessbit::{Mode, Workspace, count_each_text_once};

struct BashOutput {
    stdout: String,
    fields: BTreeMap<String, Box<RawValue>>,
    session: Option<String>,
    transcript: Option<PathBuf>,
    command: Option<String>,
    interrupted: bool,
}

impl BashOutput {
    fn parse(bytes: &[u8], stem: &str, store: bool) -> Option<Self> {
        let event = bash_event(bytes, "PostToolUse")?;
        let command = event
            .field::<Object>("tool_input")
            .and_then(|input| input.field::<String>("command"));
        if command.as_ref().is_some_and(|command| {
            command.contains(stem.trim_start()) || (store && rewrite::recalls(command))
        }) {
            return None;
        }
        let response: Object = event.field("tool_response")?;
        let stdout = response.field::<String>("stdout")?;
        response.field::<String>("stderr")?;
        let interrupted = response.field::<bool>("interrupted")?;
        let persisted = response.field::<String>("persistedOutputPath").is_some();
        if persisted || response.field::<bool>("isImage")? || stdout.contains('\0') {
            return None;
        }
        Some(Self {
            stdout,
            fields: response.0,
            session: session(&event).filter(|_| store),
            transcript: transcript(&event),
            command,
            interrupted,
        })
    }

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

fn transcript(event: &Object) -> Option<PathBuf> {
    let path = event.field::<PathBuf>("transcript_path")?;
    let Some(agent) = event.field::<String>("agent_id") else {
        return Some(path);
    };
    let agents = path.with_extension("").join("subagents");
    let name = format!("agent-{agent}.jsonl");
    let direct = agents.join(&name);
    if direct.exists() {
        return Some(direct);
    }
    let mut runs = fs::read_dir(agents.join("workflows"))
        .ok()?
        .filter_map(|run| Some(run.ok()?.path().join(&name)))
        .filter(|path| path.exists());
    runs.next().filter(|_| runs.next().is_none())
}

pub fn run(
    workspace: &Workspace,
    store: bool,
    input: impl Read,
    output: impl Write,
) -> tessbit::Result<()> {
    let Some(bytes) = read(input)? else {
        return Ok(());
    };
    let Some(stem) = rewrite::stem(&env::current_exe()?) else {
        return Ok(());
    };
    let Some(response) = BashOutput::parse(&bytes, &stem, store) else {
        return Ok(());
    };
    let session = response.session.as_ref().map(|id| format!("claude:{id}"));
    let mode = match response.command.as_deref().is_some_and(reads_file) {
        true => Mode::Text,
        false => Mode::Logs,
    };
    let blocks = match (&response.command, response.interrupted) {
        (Some(command), false) => block_modes(command),
        _ => Vec::new(),
    };
    let mut shown = Vec::new();
    let (name, measured) = count_each_text_once(|| {
        shrink::shrink(
            Some(workspace),
            shrink::Filters {
                mode,
                blocks: &blocks,
            },
            session.as_deref().map(|id| shrink::Session {
                id,
                label: response.command.as_deref(),
                transcript: response.transcript.as_deref(),
            }),
            response.stdout.as_bytes(),
            false,
            &mut shown,
        )
    })?;
    if response.write_replacement(shown, output)? {
        let recorded = shrink::record(workspace, name, measured, true);
        if let Err(err) = recorded {
            eprintln!("tessbit: statistics unavailable: {err}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::shared::MAX_EVENT_BYTES;
    use super::*;
    use serde_json::{Value, json};
    use std::path::Path;

    const STEM: &str = " | /opt/tessbit ";
    const SUFFIX: &str = " | /opt/tessbit filter --mode logs --pipeline";

    fn parse(bytes: &[u8]) -> Option<BashOutput> {
        BashOutput::parse(bytes, STEM, false)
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

    #[test]
    fn wrapped_commands_are_not_filtered_twice() {
        let mut input = event();
        input["tool_input"]["command"] = json!(format!("set -o pipefail; cargo test{SUFFIX}"));
        assert!(parse(&serde_json::to_vec(&input).unwrap()).is_none());
        input["tool_input"]["command"] = json!(format!(
            "cd /r && git diff | head -9{STEM}summarize --store diff --pipeline"
        ));
        assert!(parse(&serde_json::to_vec(&input).unwrap()).is_none());
        input["tool_input"]["command"] = json!("tessbit recall orig_20df74c78bf3");
        let bytes = serde_json::to_vec(&input).unwrap();
        assert!(BashOutput::parse(&bytes, STEM, true).is_none());
        assert!(parse(&bytes).is_some());
    }

    #[test]
    fn the_binary_path_is_quoted_only_when_needed() {
        assert_eq!(rewrite::stem(Path::new("/opt/tessbit")).unwrap(), STEM);
        assert_eq!(
            rewrite::stem(Path::new("/a b/it's/tessbit")).unwrap(),
            r" | '/a b/it'\''s/tessbit' "
        );
    }
}
