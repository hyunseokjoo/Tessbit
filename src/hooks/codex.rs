use super::rewrite;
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
    let command = rewrite::rewrite(
        &input.field::<String>("command")?,
        stem,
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
    let Some(stem) = rewrite::stem(&env::current_exe()?) else {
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
        for (before, after, shell) in [("", "", "zsh"), ("  ", " ", "bash")] {
            assert_eq!(
                wrapped(&pre(&format!("{before}cargo test{after}")), Some(shell)).unwrap(),
                json!({"hookSpecificOutput": {
                    "hookEventName": "PreToolUse", "permissionDecision": "allow",
                    "updatedInput": {
                        "command": format!("{before}set -o pipefail; cargo test{SUFFIX}{after}"),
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

    fn every_way(command: &str) -> [Option<String>; 4] {
        [(false, false), (false, true), (true, false), (true, true)].map(|(store, session)| {
            let mut event = pre(command);
            if !session {
                event.as_object_mut().unwrap().remove("session_id");
            }
            let json = wrap(
                &serde_json::to_vec(&event).unwrap(),
                STEM,
                store,
                Some("zsh"),
            )?;
            let out: Value = serde_json::from_slice(&json).unwrap();
            let command = &out["hookSpecificOutput"]["updatedInput"]["command"];
            Some(command.as_str().unwrap().to_owned())
        })
    }

    #[test]
    fn commands_outside_the_plain_grammar_are_left_as_written() {
        for command in [
            "export X=1; ls -la",
            "unset X; git status",
            "'echo' hi; ls -la",
            "\"ls\" -la",
            "wc -l K\u{3000}",
            "wc -l K\u{a0}",
            "ls -la && rm L\u{3000}",
            "\u{3000}ls -la",
            "\u{feff}echo hi && ls -la F",
            "ls -la\n",
            "\tls -la",
            "ls\t-la",
            "ls '한글'",
            "ls a'b'=c",
            "ls ''",
            "ls =x",
            "ls \"$X\"",
            "ls \"a\\b\"",
            "time ls -la",
            "X=1 ls -la",
            "unknown-program; ls -la",
            "ls -la;",
        ] {
            assert_eq!(every_way(command), [None, None, None, None], "{command:?}");
        }
    }

    fn without_additions(command: &str) -> String {
        let mut left = command.replace("set -o pipefail; ", "");
        while let Some(at) = left.find(STEM) {
            let tail = &left[at..];
            let mut len = tail.find(" --pipeline").unwrap() + " --pipeline".len();
            if tail[len..].starts_with(" --session codex:s") {
                len += " --session codex:s".len();
            }
            left.replace_range(at..at + len, "");
        }
        left
    }

    fn is_plain(command: &str) -> bool {
        let mut quote = None;
        let mut masked = String::new();
        for c in command.chars() {
            match (quote, c) {
                (_, c) if !(' '..='~').contains(&c) => return false,
                (None, '\'' | '"') => {
                    quote = Some(c);
                    masked.push('<');
                }
                (None, '<' | '>') => return false,
                (Some(open), c) if c == open => {
                    quote = None;
                    masked.push('>');
                }
                (Some('"'), '$' | '`' | '\\') => return false,
                (Some(_), _) => masked.push('q'),
                (None, c) => masked.push(c),
            }
        }
        let segments = masked
            .replace("&&", ";")
            .replace("||", ";")
            .replace('|', ";");
        quote.is_none()
            && segments.split(';').all(|segment| {
                let mut words = segment.split(' ').filter(|word| !word.is_empty());
                words.next().is_some_and(|name| {
                    [
                        "ls", "git", "rg", "grep", "find", "cat", "cd", "diff", "echo", "rm",
                        "head", "tail",
                    ]
                    .contains(&name)
                        || name.contains('/')
                            && !name
                                .starts_with(|c: char| c.is_ascii_digit() || "-+@%:,=".contains(c))
                            && !name.contains(['=', '<', '+', '@', '%', ':', ','])
                }) && words.all(|word| {
                    let bare = match word.split_once('<') {
                        Some((bare, quoted)) => {
                            if !quoted.ends_with("q>") || quoted.contains('<') {
                                return false;
                            }
                            bare
                        }
                        None => word,
                    };
                    !word.starts_with('=')
                        && bare
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_./+-@%:,=".contains(&b))
                })
            })
    }

    #[test]
    fn random_commands_are_rewritten_only_inside_the_plain_grammar_and_keep_every_byte() {
        const PROGRAMS: &[&str] = &[
            "ls -la",
            "git status",
            "git diff",
            "rg -n x",
            "grep -rn 'a b'",
            "find .",
            "ls",
            "cat a",
            "cd /r",
            "echo hi",
            "rm L",
            "./job.sh",
            "/bin/ls",
            "head -3",
            "tail -n 5",
            "export",
            "unset X",
            "declare",
            "typeset",
            "local",
            "'echo'",
            "\"ls\"",
            "X=1",
            "time",
            "eval",
            "set",
            "!",
            "[[",
            "{",
            "if",
            "unknown",
        ];
        const WORDS: &[&str] = &[
            "a",
            "-n",
            "src/x.rs",
            "a=b",
            "=b",
            "'a b'",
            "\"a b\"",
            "''",
            "'$x'",
            "\"$x\"",
            "a'b'=c",
            "'a''b'",
            "-g'!x'",
            "$x",
            "$(x)",
            "*",
            "~",
            "{a,b}",
            "#c",
            "a\\ b",
            ">o",
            "2>&1",
            "<i",
            "(a)",
            "`x`",
            "한글",
            "'é'",
            "K\u{3000}",
            "K\u{a0}",
            "if",
            "done",
        ];
        const JOINS: &[&str] = &[
            " && ", " || ", "; ", " | ", ";", "|", " & ", "\n", "|&", ";;",
        ];
        const STRAY: &[&str] = &[
            " ", "\t", "\n", "\r", "\u{b}", "\u{3000}", "\u{a0}", "\u{feff}", "\u{200b}", "'",
            "\"", "\\", "$", "`", "#", ";", "&", "|", "=", "!", "^", "[", "é", "\u{7f}",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % n
        };
        let (mut rewritten, mut untouched) = (0, 0);
        for _ in 0..20_000 {
            let plain = below(2) == 0;
            let mut pick = |from: &[&'static str], common: usize| {
                let odd = !plain && below(4) == 0;
                from[below(if odd { from.len() } else { common })]
            };
            let mut command = String::new();
            for index in 0..pick(&["1", "2", "3"], 3).parse::<usize>().unwrap() {
                if index > 0 {
                    command.push_str(pick(JOINS, 6));
                }
                command.push_str(pick(PROGRAMS, 15));
                for _ in 0..pick(&["0", "1", "2"], 3).parse::<usize>().unwrap() {
                    command.push(' ');
                    command.push_str(pick(WORDS, 4));
                }
            }
            if below(3) == 0 {
                let mut at = below(command.len() + 1);
                while !command.is_char_boundary(at) {
                    at -= 1;
                }
                command.insert_str(at, STRAY[below(STRAY.len())]);
            }
            for out in every_way(&command) {
                let Some(out) = out else {
                    untouched += 1;
                    continue;
                };
                rewritten += 1;
                assert!(is_plain(&command), "{command:?}\n{out:?}");
                assert_eq!(without_additions(&out), command, "{out:?}");
            }
        }
        assert!(
            rewritten > 10_000 && untouched > 10_000,
            "{rewritten} {untouched}"
        );
    }
}
