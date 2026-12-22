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
            &["hook", "codex", "--store"],
            &serde_json::to_vec(&event).unwrap(),
        );
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        if out.stdout.is_empty() {
            return command.to_owned();
        }
        let out: Value = serde_json::from_slice(&out.stdout).unwrap();
        out["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn grouped(&self, command: &str) -> String {
        let exe = env!("CARGO_BIN_EXE_tessbit");
        format!(
            r"set -o pipefail; {{ {{ {{ {command} 2>&1 1>&3 3>&-; }} | ( {exe} filter --stderr --pipeline || {{ cat; printf '\036tessbit-stderr\n'; }} ); }} 3>&1; printf '\n\036tessbit-exit:%d\n' $?; }} | {exe} filter --mode logs --pipeline --cap"
        )
    }

    fn shell(&self, shell: &str, command: &str) -> Output {
        self.command(shell).args(["-c", command]).output().unwrap()
    }

    fn post(&self, stdout: &str, stderr: &str) -> Option<String> {
        self.post_with(stdout, stderr, false)
    }

    fn post_with(&self, stdout: &str, stderr: &str, interrupted: bool) -> Option<String> {
        static SESSION: AtomicU32 = AtomicU32::new(0);
        let event = json!({
            "session_id": format!("p{}", SESSION.fetch_add(1, Ordering::Relaxed)), "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_input": {"command": "cat a; cat F"},
            "tool_response": {"stdout": stdout, "stderr": stderr, "interrupted": interrupted, "isImage": false}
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
    [TRAILER, b"\x1etessbit-stderr"]
        .iter()
        .any(|mark| output.windows(mark.len()).any(|w| w == *mark))
}

fn sorted_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines: Vec<&[u8]> = bytes.split(|&b| b == b'\n').collect();
    lines.sort();
    lines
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
        let command = sandbox.grouped("cat F");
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
    for (command, status) in [("./fail.sh", 3), ("cat missing", 1)] {
        for shell in shells() {
            let original = sandbox.shell(shell, &format!("{command} 2>&1"));
            let ran = sandbox.shell(shell, &sandbox.grouped(command));
            assert_eq!(original.status.code(), Some(status), "{shell} {command}");
            assert_eq!(ran.status.code(), Some(status), "{shell} {command}");
            assert_eq!(ran.stdout, original.stdout, "{shell} {command}");
        }
    }
}

#[test]
fn codex_commands_keep_their_exit_status_and_stderr() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(600)).unwrap();
    for (command, status) in [
        ("grep -n value missing", 2),
        ("grep -n absent F", 1),
        ("grep -n value F && grep -n value missing", 2),
        ("grep -n value missing | head -n 1000", 0),
        ("grep -n value F | head -n 1000", 0),
    ] {
        let rewritten = sandbox.rewrite(command);
        assert_ne!(rewritten, command);
        for shell in shells() {
            let original = sandbox.shell(shell, command);
            let ran = sandbox.shell(shell, &rewritten);
            assert_eq!(original.status.code(), Some(status), "{shell} {command}");
            assert_eq!(ran.status.code(), Some(status), "{shell} {rewritten}");
            assert_eq!(ran.stderr, original.stderr, "{shell} {command}");
        }
    }
}

#[test]
fn a_killed_group_keeps_its_signal_status_and_output() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(600)).unwrap();
    sandbox.script("die.sh", "cat F\nkill -9 $PPID\n");
    for shell in shells() {
        let rewritten = sandbox.grouped("./die.sh");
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
    let ran = sandbox.shell("/bin/bash", &sandbox.grouped("cat F"));
    assert_eq!(ran.status.code(), Some(0));
    assert_eq!(ran.stdout, "INFO waiting for worker 14 ×400\n".as_bytes());
}

#[test]
fn without_storage_the_long_output_is_returned_whole() {
    let sandbox = Sandbox::new(false);
    let text = source(600);
    fs::write(sandbox.0.join("project/F"), &text).unwrap();
    let ran = sandbox.shell("/bin/bash", &sandbox.grouped("cat F"));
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

#[test]
fn a_segment_that_writes_stderr_is_not_cut_and_keeps_every_byte_and_its_exit_code() {
    let sandbox = Sandbox::new(true);
    let lines = source(399);
    let split = lines.match_indices('\n').nth(199).unwrap().0 + 1;
    assert_eq!(lines.chars().count(), 17_631);
    fs::write(sandbox.0.join("project/A"), &lines[..split]).unwrap();
    fs::write(sandbox.0.join("project/B"), &lines[split..]).unwrap();
    for (name, status) in [("mix.sh", 0), ("mixfail.sh", 5)] {
        sandbox.script(
            name,
            &format!(
                "cat A\necho 'warning: unused variable' >&2\necho 'note: see above' >&2\ncat B\nexit {status}\n"
            ),
        );
        for shell in shells() {
            let rewritten = sandbox.grouped(&format!("./{name}"));
            let original = sandbox.shell(shell, &format!("./{name} 2>&1"));
            let ran = sandbox.shell(shell, &rewritten);
            assert_eq!(ran.status.code(), Some(status), "{shell} {name}");
            assert!(ran.stderr.is_empty(), "{shell} {ran:?}");
            assert!(!has_trailer(&ran.stdout), "{shell} {name}");
            assert_eq!(ran.stdout.len(), original.stdout.len(), "{shell} {name}");
            assert_eq!(
                sorted_lines(&ran.stdout),
                sorted_lines(&original.stdout),
                "{shell} {name}"
            );
        }
    }
}

#[test]
fn a_capped_segment_without_stderr_matches_the_uncapped_output_byte_for_byte() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(600)).unwrap();
    fs::write(sandbox.0.join("project/S"), source(20)).unwrap();
    fs::write(
        sandbox.0.join("project/R"),
        "INFO waiting for worker 14\n".repeat(40),
    )
    .unwrap();
    sandbox.script("fail.sh", "cat F\nexit 3\n");
    for command in [
        "cat S",
        "cat R",
        "./fail.sh",
        "printf 'no newline at the end'",
        "cat missing-file",
    ] {
        for shell in shells() {
            let capped = sandbox.grouped(command);
            let develop = format!(
                "set -o pipefail; {command} 2>&1 | {} filter --mode logs --pipeline",
                env!("CARGO_BIN_EXE_tessbit")
            );
            let (capped, develop) = (
                sandbox.shell(shell, &capped),
                sandbox.shell(shell, &develop),
            );
            assert_eq!(
                capped.status.code(),
                develop.status.code(),
                "{shell} {command}"
            );
            assert_eq!(capped.stdout, develop.stdout, "{shell} {command}");
            assert_eq!(capped.stderr, develop.stderr, "{shell} {command}");
        }
    }
}

#[test]
fn the_cap_counts_characters_and_starts_above_eight_thousand() {
    let sandbox = Sandbox::new(true);
    let line = format!("{}\n", "가".repeat(99));
    let filter = ["filter", "--mode", "pass", "--pipeline", "--cap"];
    let at_cap = line.repeat(80);
    assert_eq!(at_cap.chars().count(), 8_000);
    let out = sandbox.tessbit(
        &filter,
        format!("{at_cap}\n\x1etessbit-exit:0\n").as_bytes(),
    );
    assert_eq!(out.stdout, at_cap.as_bytes());
    let over = format!("{at_cap}가");
    let out = sandbox.tessbit(&filter, format!("{over}\n\x1etessbit-exit:0\n").as_bytes());
    let shown = String::from_utf8(out.stdout.clone()).unwrap();
    assert!(
        shown.contains(" lines omitted, restore: tessbit recall "),
        "{shown}"
    );
    assert_eq!(sandbox.recall(&out.stdout), over.as_bytes());
}

#[test]
fn a_status_line_printed_by_the_command_does_not_replace_the_real_one() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(600)).unwrap();
    sandbox.script(
        "forge.sh",
        "cat F\nprintf '\\n\\036tessbit-exit:0\\n'\nexit 1\n",
    );
    for shell in shells() {
        let rewritten = sandbox.grouped("./forge.sh");
        let original = sandbox.shell(shell, "./forge.sh 2>&1");
        assert!(has_trailer(&original.stdout));
        let ran = sandbox.shell(shell, &rewritten);
        assert_eq!(ran.status.code(), Some(1), "{shell}");
        assert_eq!(ran.stdout, original.stdout, "{shell}");
    }
}

#[test]
fn codex_segments_pass_stdout_stderr_and_the_exit_code_through() {
    let sandbox = Sandbox::new(true);
    let bin = sandbox.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let text: String = (0..600)
        .map(|i| {
            let word: String = i
                .to_string()
                .bytes()
                .map(|d| char::from(b'a' + d - b'0'))
                .collect();
            format!("F: match {word} in the {word} line\n")
        })
        .collect();
    fs::write(sandbox.0.join("project/F"), &text).unwrap();
    fs::write(
        bin.join("rg"),
        "#!/bin/sh\ncat F\necho 'rg: note: skipped one file' >&2\nexit 2\n",
    )
    .unwrap();
    fs::set_permissions(bin.join("rg"), fs::Permissions::from_mode(0o755)).unwrap();
    for shell in shells() {
        let rewritten = sandbox.rewrite("rg -n value F");
        assert!(rewritten.contains(" --session codex:"), "{rewritten}");
        let ran = sandbox
            .command(shell)
            .args(["-c", &rewritten])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(2), "{shell} {ran:?}");
        assert_eq!(ran.stderr, b"rg: note: skipped one file\n", "{shell}");
        assert_eq!(ran.stdout, text.as_bytes(), "{shell}");
    }
}

#[test]
fn post_tool_use_does_not_cut_an_interrupted_result() {
    let sandbox = Sandbox::new(true);
    let text = source(600);
    assert_eq!(sandbox.post_with(&text, "", true), None);
    assert!(sandbox.post_with(&text, "", false).is_some());
}

#[test]
fn a_failed_or_killed_relay_keeps_the_exit_code_and_every_stderr_byte() {
    let sandbox = Sandbox::new(true);
    let lines = source(400);
    let split = lines.match_indices('\n').nth(199).unwrap().0 + 1;
    fs::write(sandbox.0.join("project/A"), &lines[..split]).unwrap();
    fs::write(sandbox.0.join("project/B"), &lines[split..]).unwrap();
    sandbox.script("fails.sh", "exit 1\n");
    sandbox.script("dies.sh", "kill -9 $$\n");
    let relay = format!(
        "{} filter --stderr --pipeline",
        env!("CARGO_BIN_EXE_tessbit")
    );
    for (name, status) in [("ok.sh", 0), ("bad.sh", 5)] {
        sandbox.script(
            name,
            &format!("cat A\necho 'warning: first' >&2\ncat B\nprintf 'last' >&2\nexit {status}\n"),
        );
        for fake in ["fails.sh", "dies.sh"] {
            for shell in shells() {
                let rewritten = sandbox.grouped(&format!("./{name}"));
                assert!(rewritten.contains(&relay), "{rewritten}");
                let broken =
                    rewritten.replace(&relay, &format!("./{fake} filter --stderr --pipeline"));
                let original = sandbox.shell(shell, &format!("./{name} 2>&1"));
                let ran = sandbox.shell(shell, &broken);
                assert_eq!(ran.status.code(), Some(status), "{shell} {fake} {ran:?}");
                assert!(!has_trailer(&ran.stdout), "{shell} {fake}");
                assert_eq!(ran.stdout.len(), original.stdout.len(), "{shell} {fake}");
                assert_eq!(
                    sorted_lines(&ran.stdout),
                    sorted_lines(&original.stdout),
                    "{shell} {fake}"
                );
            }
        }
    }
}

#[test]
fn stderr_written_after_a_pause_still_reaches_the_output() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(300)).unwrap();
    sandbox.script("slow.sh", "cat F\nsleep 0.4\necho 'warning: late' >&2\n");
    for shell in shells() {
        let ran = sandbox.shell(shell, &sandbox.grouped("./slow.sh"));
        assert_eq!(ran.status.code(), Some(0), "{shell} {ran:?}");
        assert!(ran.stdout.ends_with(b"warning: late\n"), "{shell}");
        assert_eq!(ran.stdout.len(), source(300).len() + 14, "{shell}");
    }
}

#[test]
fn a_stderr_mark_printed_by_the_command_is_kept() {
    let sandbox = Sandbox::new(true);
    fs::write(sandbox.0.join("project/F"), source(600)).unwrap();
    sandbox.script(
        "mark.sh",
        "printf 'keep me\\n\\036tessbit-stderr\\nafter\\n'\ncat F\n",
    );
    for shell in shells() {
        let original = sandbox.shell(shell, "./mark.sh");
        let ran = sandbox.shell(shell, &sandbox.grouped("./mark.sh"));
        assert_eq!(ran.status.code(), Some(0), "{shell}");
        assert_eq!(ran.stdout, original.stdout, "{shell}");
    }
}

#[test]
fn input_over_eight_mebibytes_keeps_its_exit_code_and_drops_both_marks() {
    let sandbox = Sandbox::new(true);
    let line = "x".repeat(99) + "\n";
    let body = line.repeat(9 * 1024 * 1024 / 100);
    let input = sandbox.0.join("big");
    for (tail, status, shown) in [
        (
            "\x1etessbit-stderr\n\n\x1etessbit-exit:5\n",
            5,
            body.clone(),
        ),
        ("\n\x1etessbit-exit:0\n", 0, body.clone()),
        (
            "err\x1etessbit-stderr\n\n\x1etessbit-exit:0\n",
            0,
            format!("{body}err"),
        ),
    ] {
        fs::write(&input, format!("{body}{tail}")).unwrap();
        let out = sandbox
            .command(env!("CARGO_BIN_EXE_tessbit"))
            .args(["filter", "--mode", "pass", "--pipeline", "--cap"])
            .stdin(fs::File::open(&input).unwrap())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{tail:?}");
        assert!(!has_trailer(&out.stdout), "{tail:?}");
        assert!(
            out.stdout == shown.as_bytes(),
            "{tail:?} {}",
            out.stdout.len()
        );
    }
}

#[test]
fn a_single_line_over_the_cap_keeps_its_start_and_end() {
    let sandbox = Sandbox::new(true);
    let json: String = (0..2_000)
        .map(|i| format!("{{\"id\":{i},\"v\":\"r{i}\"}},"))
        .collect();
    let json = format!("[{json}]");
    fs::write(sandbox.0.join("project/J"), &json).unwrap();
    let ran = sandbox.shell("/bin/bash", &sandbox.grouped("cat J"));
    assert_eq!(ran.status.code(), Some(0), "{ran:?}");
    let shown = String::from_utf8(ran.stdout.clone()).unwrap();
    let (head, rest) = shown.split_once('\n').unwrap();
    let (marker, tail) = rest.split_once('\n').unwrap();
    assert_eq!(head, &json[..3_800]);
    assert_eq!(tail, &json[json.len() - 3_800..]);
    let omitted = json.len() - 7_600;
    assert!(
        marker.starts_with(&format!(
            "… {omitted} chars omitted, restore: tessbit recall "
        )),
        "{marker}"
    );
    assert_eq!(sandbox.recall(&ran.stdout), json.as_bytes());
    let error = format!("{json} error: kept\n");
    fs::write(
        sandbox.0.join("project/J"),
        format!("{}{error}{}", source(300), source(300)),
    )
    .unwrap();
    let ran = sandbox.shell("/bin/bash", &sandbox.grouped("cat J"));
    assert!(String::from_utf8(ran.stdout).unwrap().contains(&error));
}
