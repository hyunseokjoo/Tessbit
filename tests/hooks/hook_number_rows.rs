#![cfg(unix)]

use super::rows::restore;
use super::sandbox::{TempDir, feed, isolated, tessbit};
use serde_json::{Value, json};
use std::fs;

const CARGO: &str = include_str!("../fixtures/logs/cargo-test-results.log");
const PING: &str = include_str!("../fixtures/logs/ping.log");

struct Project(TempDir);

impl Project {
    fn new() -> Self {
        let project = Self(TempDir::new());
        let out = feed(
            tessbit(&project.0).arg("init").current_dir(&*project.0),
            b"",
        );
        assert!(out.status.success(), "{out:?}");
        let rows: String = (1..=60)
            .map(|i| format!("    let value_{i} = compute({i}, {});\n", i * i % 47))
            .collect();
        let table: String = (1..=40)
            .map(|i| format!("{i} {} 0.{:03} step\n", i * 7 % 13, i * 37 % 101))
            .collect();
        fs::write(project.0.join("rows.rs"), rows).unwrap();
        fs::write(project.0.join("table.txt"), table).unwrap();
        project
    }

    fn commit(&self) {
        self.bash(
            "mkdir d && cp rows.rs d && git init -q && git add rows.rs table.txt d && \
             git -c user.name=t -c user.email=t@example.invalid commit -qm c",
        );
    }

    fn bash(&self, command: &str) -> String {
        let out = isolated("/bin/bash", &self.0)
            .args(["-c", command])
            .current_dir(&*self.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{command}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn hook(&self, args: &[&str], event: &Value) -> Option<Value> {
        let out = feed(
            tessbit(&self.0)
                .arg("hook")
                .args(args)
                .current_dir(&*self.0),
            &serde_json::to_vec(event).unwrap(),
        );
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        (!out.stdout.is_empty()).then(|| serde_json::from_slice(&out.stdout).unwrap())
    }

    fn claude(&self, args: &[&str], command: &str, stdout: &str) -> String {
        let transcript = self.0.join("s1.jsonl");
        let event = json!({
            "session_id": "s1", "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_input": {"command": command}, "transcript_path": transcript,
            "tool_response": {"stdout": stdout, "stderr": "", "interrupted": false, "isImage": false}
        });
        let args = [&["claude"], args].concat();
        let shown = match self.hook(&args, &event) {
            Some(out) => out["hookSpecificOutput"]["updatedToolOutput"]["stdout"]
                .as_str()
                .unwrap()
                .to_owned(),
            None => stdout.to_owned(),
        };
        let mut lines = fs::read_to_string(&transcript).unwrap_or_default();
        let at = lines.lines().count();
        let result = json!({
            "uuid": at.to_string(), "parentUuid": at.checked_sub(1).map(|at| at.to_string()),
            "message": {"content": [{"type": "tool_result", "content": shown.trim_end()}]}
        });
        lines.push_str(&format!("{result}\n"));
        fs::write(&transcript, lines).unwrap();
        shown
    }

    fn codex(&self, args: &[&str], command: &str) -> Option<String> {
        let event = json!({
            "session_id": "s1", "hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_input": {"command": command}
        });
        let out = self.hook(&[&["codex"], args].concat(), &event)?;
        let command = &out["hookSpecificOutput"]["updatedInput"]["command"];
        Some(command.as_str().unwrap().to_owned())
    }
}

#[test]
fn file_contents_reach_claude_byte_for_byte() {
    let project = Project::new();
    project.commit();
    for command in [
        "cat rows.rs",
        "cat -n table.txt",
        "cd d && cat rows.rs",
        "for f in rows.rs table.txt; do cat \"$f\"; done",
        "ls *.rs | while read f; do\ncat $f\ndone",
        "cat rows.rs | grep value",
        "cat table.txt | head -n 30",
        "sed -n '5,40p' rows.rs",
        "head -n 30 table.txt",
        "tail -n 30 table.txt",
        "nl rows.rs",
        "/bin/cat rows.rs",
        "\\cat rows.rs",
        "bash -c 'cat rows.rs'",
        "eval \"cat rows.rs\"",
        "R=cat; $R rows.rs",
        "echo rows.rs | xargs cat",
        "find . -name table.txt -exec cat {} +",
        "echo \"$(cat rows.rs)\"",
        "true || false; true && cat table.txt",
        "echo top | cat - rows.rs",
        "git show HEAD:rows.rs",
        "git -C . show HEAD:table.txt | head -n 30",
    ] {
        let stdout = project.bash(command);
        assert!(stdout.lines().count() >= 30, "{command}");
        assert_eq!(project.claude(&[], command, &stdout), stdout, "{command}");
    }
}

#[test]
fn pagers_that_open_a_file_reach_claude_byte_for_byte() {
    let project = Project::new();
    let stdout = project.bash("cat rows.rs");
    for command in [
        "less rows.rs",
        "more rows.rs",
        "bat -p rows.rs",
        "cd d && bat --plain rows.rs | head -60",
        "true || less rows.rs",
    ] {
        assert_eq!(project.claude(&[], command, &stdout), stdout, "{command}");
    }
    for command in [
        "ping host | less",
        "ping host |more",
        "ping host 2>&1 | bat -p",
    ] {
        assert!(
            project.claude(&[], command, PING).len() * 2 < PING.len(),
            "{command}"
        );
    }
}

#[test]
fn blobs_named_by_hash_reach_both_agents_byte_for_byte() {
    let mut rewritten = 0;
    for command in [
        "git show BLOB",
        "git --no-pager show BLOB | head -n 50",
        "git cat-file -p BLOB",
        "git cat-file blob BLOB | tail -n 50",
        "cd d && git show BLOB",
    ] {
        let project = Project::new();
        project.commit();
        let blob = project.bash("git rev-parse HEAD:rows.rs");
        let command = command.replace("BLOB", blob.trim());
        let stdout = project.bash(&command);
        assert!(stdout.lines().count() >= 50, "{command}");
        for args in [&[][..], &["--store"]] {
            assert_eq!(project.claude(args, &command, &stdout), stdout, "{command}");
            if let Some(shorter) = project.codex(args, &command) {
                rewritten += 1;
                assert_eq!(project.bash(&shorter), stdout, "{shorter}");
            }
        }
    }
    let supported = Project::new().codex(&[], "git status").is_some();
    assert_eq!(rewritten, if supported { 3 } else { 0 });
}

#[test]
fn command_output_with_number_rows_is_folded_for_claude() {
    let project = Project::new();
    for (command, stdout) in [
        ("cargo test --locked 2>&1 | grep \"test result\"", CARGO),
        (
            "cargo test --locked 2>&1 | grep 'test result' | tail -60",
            CARGO,
        ),
        ("cargo test --locked 2>&1|tail -n 60", CARGO),
        ("cargo test 2>&1 | sed -n '/test result/p'", CARGO),
        ("ping -c 12 -i 0.2 127.0.0.1", PING),
        ("cd /tmp && ping -c 12 127.0.0.1 2>&1 | head -20", PING),
        ("for i in 1 2 3; do ./ping.sh; done", PING),
        ("python3 bench.py", PING),
        ("./head-count --cat=no", PING),
    ] {
        let shown = project.claude(&[], command, stdout);
        assert!(shown.len() * 2 < stdout.len(), "{command}\n{shown}");
        assert!(shown.contains("  x12\n") || shown.contains("  x55\n"));
    }
}

#[test]
fn file_contents_reach_codex_byte_for_byte() {
    let project = Project::new();
    project.commit();
    if project.codex(&[], "git status").is_none() {
        return;
    }
    let mut rewritten = 0;
    for args in [&[][..], &["--store"]] {
        for command in [
            "cat rows.rs",
            "cd d && cat rows.rs",
            "cat rows.rs | head -n 30",
            "sed -n '5,40p' rows.rs",
            "head -n 30 table.txt",
            "tail -n 30 table.txt",
            "git show HEAD:rows.rs",
            "git show HEAD:table.txt | head -n 30",
            "cat table.txt; git status",
            "cat rows.rs && ls d",
        ] {
            let Some(shorter) = project.codex(args, command) else {
                continue;
            };
            rewritten += 1;
            let file = command.split([';', '&']).next().unwrap();
            assert!(
                project.bash(&shorter).starts_with(&project.bash(file)),
                "{shorter}"
            );
        }
    }
    assert!(rewritten >= 4, "{rewritten}");
}

#[test]
fn turning_off_the_logs_bit_also_turns_off_shortened_reads() {
    let project = Project::new();
    let repeated = "the same long line\n".repeat(9);
    let folded = "the same long line ×9\n";
    assert_eq!(project.claude(&[], "cat f", &repeated), folded);
    let off = ["bit", "disable", "compression.logs"];
    let out = feed(tessbit(&project.0).args(off).current_dir(&*project.0), b"");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(project.claude(&[], "cat f", &repeated), repeated);
    assert_eq!(project.claude(&[], "ping host", PING), PING);
}

#[test]
fn folded_rows_next_to_earlier_output_references_restore_the_original() {
    let project = Project::new();
    let step = |from: usize, count: usize| -> String {
        (from..from + count)
            .map(|i| format!("step {i} loss {}.{:03} done\n", i * 7 % 11, i * 271 % 997))
            .collect()
    };
    let epochs = |from: usize| -> String {
        (from..from + 3)
            .map(|n| "epoch line that repeats\n".repeat(4) + &step(n * 100, 6))
            .collect()
    };
    let parts: Vec<String> = (0..5).map(|n| step(1000 * n, 45 + n)).collect();
    for part in &parts {
        let shown = project.claude(&["--store"], "./bench", part);
        assert!(shown.contains("  x4"), "{shown}");
        assert_eq!(restore(&shown), *part);
    }
    for (stdout, markers) in [
        (step(1990, 10) + &parts[2] + &step(2047, 20), 1),
        (format!("{}{}{}", parts[1], epochs(7), parts[3]), 2),
        (parts.concat(), 5),
        (
            format!("{}{}", parts[4], step(9000, 12))
                .trim_end()
                .to_owned(),
            1,
        ),
    ] {
        let shown = project.claude(&["--store"], "./bench", &stdout);
        assert!(shown.contains("  x"), "{shown}");
        let (_, reference) = shown.split_once("tessbit recall ").unwrap();
        let recall = ["recall", &reference[..17]];
        let back = feed(
            tessbit(&project.0).args(recall).current_dir(&*project.0),
            b"",
        );
        assert_eq!(back.stdout, stdout.as_bytes());
        let original: Vec<&str> = stdout.split_inclusive('\n').collect();
        let mut restored: Vec<&str> = Vec::new();
        let expanded = restore(&shown);
        for line in expanded.split_inclusive('\n') {
            let Some(rest) = line.strip_prefix("[= ") else {
                restored.push(line);
                continue;
            };
            let (count, rest) = rest
                .split_once(" lines shown earlier: ./bench, lines ")
                .unwrap();
            let (range, _) = rest.split_once(" | ").unwrap();
            let (first, last) = range.split_once('-').unwrap();
            let (count, first, last): (usize, usize, usize) = (
                count.parse().unwrap(),
                first.parse().unwrap(),
                last.parse().unwrap(),
            );
            assert_eq!(last + 1 - first, count);
            let at = restored.len();
            let lines = &original[at..at + count];
            let earlier = |part: &String| {
                let part: Vec<&str> = part.split_inclusive('\n').collect();
                part.get(first - 1..last) == Some(lines)
            };
            assert!(parts.iter().any(earlier), "{line}");
            restored.extend(lines);
        }
        assert_eq!(restored.concat(), stdout, "{shown}");
        assert_eq!(expanded.matches("[= ").count(), markers, "{shown}");
    }
}
