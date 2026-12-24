#![cfg(unix)]

use super::sandbox::{TempDir, feed, tessbit};
use serde_json::{Value, json};
use std::fs;

const MATCHES: &str = "\
src/shell/words.rs:12:fn first() {}
src/shell/words.rs:19:fn second() {}
src/shell/words.rs-20-// after
--
src/shell/parse.rs:7:fn third() {}
src/shell/parse.rs:9:fn fourth() {}
";
const PATHS: &str = "\
src/shell/words.rs
src/shell/parse.rs
src/shell/quote.rs
src/shell/split.rs
src/shell/stage.rs
";
const LONG: &str = "\
-rw-r--r--@ 1 builder  staff   1204 Dec  1 10:00 words.rs
-rw-r--r--@ 1 builder  staff  31204 Dec  1 10:00 parse.rs
-rw-r--r--@ 1 builder  staff    204 Dec  1 10:00 quote.rs
";
const DIFF: &str = "\
diff --git a/src/shell/words.rs b/src/shell/words.rs
index 1111111..2222222 100644
--- a/src/shell/words.rs
+++ b/src/shell/words.rs
@@ -1,2 +1,2 @@
 fn main() {
-    old();
+    new();
diff --git a/src/shell/parse.rs b/src/shell/parse.rs
index 3333333..4444444 100644
--- a/src/shell/parse.rs
+++ b/src/shell/parse.rs
@@ -1 +1 @@
-one
+two
";
const STATUS: &str = "\
On branch main
Your branch is up to date with 'origin/main'.

Changes not staged for commit:
  (use \"git add <file>...\" to update what will be committed)
  (use \"git restore <file>...\" to discard changes in working directory)
\tmodified:   src/shell/words.rs

no changes added to commit (use \"git add\" and/or \"git commit -a\")
";

struct Home(TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(TempDir::new());
        home.tessbit(&["init"], b"");
        home
    }

    fn tessbit(&self, args: &[&str], input: &[u8]) -> String {
        let out = feed(tessbit(&self.0).args(args).current_dir(&*self.0), input);
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn mode(&self, mode: &str, text: &str) -> String {
        let shown = self.tessbit(&["filter", "--mode", mode], text.as_bytes());
        assert!(shown.len() < text.len(), "{mode}");
        shown
    }

    fn event(&self, command: &str, stdout: &str) -> Value {
        json!({
            "session_id": "s1", "hook_event_name": "PostToolUse", "tool_name": "Bash",
            "tool_input": {"command": command}, "transcript_path": self.0.join("s1.jsonl"),
            "tool_response": {
                "stdout": stdout, "stderr": "", "interrupted": false, "isImage": false
            }
        })
    }

    fn send(&self, args: &[&str], event: &Value) -> Option<String> {
        let args = [&["hook", "claude"], args].concat();
        let out = self.tessbit(&args, &serde_json::to_vec(event).unwrap());
        let out: Value = (!out.is_empty()).then(|| serde_json::from_str(&out).unwrap())?;
        let stdout = &out["hookSpecificOutput"]["updatedToolOutput"]["stdout"];
        Some(stdout.as_str().unwrap().to_owned())
    }

    fn shown(&self, command: &str, stdout: &str) -> String {
        self.send(&[], &self.event(command, stdout))
            .unwrap_or_else(|| stdout.to_owned())
    }

    fn session(&self, command: &str, stdout: &str) -> String {
        let shown = self
            .send(&["--store"], &self.event(command, stdout))
            .unwrap_or_else(|| stdout.to_owned());
        let path = self.0.join("s1.jsonl");
        let mut lines = fs::read_to_string(&path).unwrap_or_default();
        let at = lines.lines().count();
        let result = json!({
            "uuid": at.to_string(), "parentUuid": at.checked_sub(1).map(|at| at.to_string()),
            "message": {"content": [{"type": "tool_result", "content": shown.trim_end()}]}
        });
        lines.push_str(&format!("{result}\n"));
        fs::write(path, lines).unwrap();
        shown
    }
}

#[test]
fn one_command_output_equals_its_filter_mode() {
    let home = Home::new();
    for (command, mode, text) in [
        ("rg -n 'fn ' src", "matches", MATCHES),
        ("grep -rnE -A1 'fn ' src | head -50", "matches", MATCHES),
        ("git -C /tmp/work grep -n fn", "matches", MATCHES),
        ("find src -name '*.rs'", "paths", PATHS),
        ("git ls-files src", "paths", PATHS),
        ("git diff --name-only HEAD~1", "paths", PATHS),
        ("rg -l fn src", "paths", PATHS),
        ("ls -l src", "ls-long", LONG),
        ("/bin/ls -la src", "ls-long", LONG),
        ("git diff", "diff", DIFF),
        ("git --no-pager diff \"$BASE\" HEAD -- src", "diff", DIFF),
    ] {
        let expected = home.mode(mode, text);
        assert_eq!(home.shown(command, text), expected, "{command}");
        assert_eq!(
            home.shown(command, text.trim_end()),
            expected.trim_end(),
            "{command}"
        );
    }
}

#[test]
fn only_the_blocks_change_in_mixed_output() {
    let home = Home::new();
    let command =
        "for d in a b; do echo \"== $d\"; rg -n fn $d; done; git diff $(git merge-base a b)
        find src -type f | sort; ls -l src; git status";
    let text = format!(
        "== a\nalpha: 1\n{MATCHES}== b\n{DIFF}== paths\n{PATHS}\ntotal 24\n{LONG}{STATUS}last line\n"
    );
    let expected = format!(
        "== a\nalpha: 1\n{}== b\n{}== paths\n{}\ntotal 24\n{}{STATUS}last line\n",
        home.mode("matches", MATCHES),
        home.mode("diff", DIFF),
        home.mode("paths", PATHS),
        home.mode("ls-long", LONG),
    );
    assert_eq!(home.shown(command, &text), expected);
    let heredoc = "cat > /tmp/note.txt <<'EOF'\nscratch\nEOF\ngit diff";
    assert_eq!(home.shown(heredoc, DIFF), home.mode("diff", DIFF));
    let python = "python3 - <<'EOF'\nimport subprocess\n\
        print(subprocess.run(['git','ls-files'],capture_output=True,text=True).stdout)\nEOF";
    assert_eq!(home.shown(python, PATHS), home.mode("paths", PATHS));
}

#[test]
fn output_that_may_hold_file_contents_is_unchanged() {
    let home = Home::new();
    let text = format!("top\n{MATCHES}= x\n{DIFF}= y\n{PATHS}\n{LONG}= z\n{STATUS}");
    let all = "rg -n x; git diff; find .; ls -l; git status";
    for printer in [
        "cat a.diff",
        "sed -n 1,50p notes.txt",
        "head -40 notes.txt",
        "bash -c 'tail -40 notes.txt'",
        "git show HEAD:notes.txt",
        "git show HEAD",
        "awk '{print}' notes.txt",
        "sort notes.txt",
        "echo \"$(<notes.txt)\"",
        "while read l; do echo \"$l\"; done < notes.txt",
        "python3 -c 'print(open(\"notes.txt\").read())'",
        "python3 -c 'print(Path(\"notes.txt\").read_text())'",
        "python3 -c 'print(Path(\"notes.txt\").read_bytes().decode())'",
        "deno eval 'console.log(Deno.readTextFileSync(\"notes.txt\"))'",
        "node -e 'console.log(fs.readFileSync(\"notes.txt\", \"utf8\"))'",
        "grep rs notes.txt",
        "grep -o 'src.*' notes.txt",
        "rg rs notes.txt | head -n 40",
        "find . -name notes.txt | xargs grep -h rs",
        "cat > a <<'EOF'\nx\nEOF\ncat notes.txt",
    ] {
        for command in [
            printer.to_owned(),
            format!("{printer}; {all}"),
            format!("{all} && {printer}"),
        ] {
            assert_eq!(home.shown(&command, &text), text, "{command}");
        }
    }
}

#[test]
fn a_block_needs_a_command_that_prints_its_kind() {
    let home = Home::new();
    for (command, text) in [
        ("python3 - <<'EOF'\nprint('a.py:12: note')\nEOF", MATCHES),
        ("python3 -c 'print(s.find(x))'", PATHS),
        ("git status; rg -n x", PATHS),
        ("find . -type f", MATCHES),
        ("rg -c x src", MATCHES),
        ("ls src", LONG),
        ("git diff --stat", DIFF),
        ("git log --oneline", STATUS),
        ("git status --short", STATUS),
        ("./report.sh", DIFF),
    ] {
        assert_eq!(home.shown(command, text), text, "{command}");
    }
}

#[test]
fn a_block_the_next_line_would_seem_to_join_is_unchanged() {
    let home = Home::new();
    for (command, block, next) in [
        ("rg -n x src; grep -n x one.rs", MATCHES, "14:let x = 1;\n"),
        ("rg -n x src; ls lib/a.rs", MATCHES, "lib/a.rs\n"),
        ("find src; ls", PATHS, "LICENSE\n"),
        ("find src; ls", PATHS, "docs  tests\n"),
        ("find src; ls -C", PATHS, "docs\t\ttests\n"),
        (
            "find src; rg -n -B1 x src",
            PATHS,
            "src/shell/words.rs-11-}\nsrc/shell/words.rs:12:fn first() {}\n",
        ),
        (
            "find src; rg -n x src",
            PATHS,
            "src/shell/words.rs:12:fn first() {}\n",
        ),
        (
            "git ls-files src",
            PATHS,
            "\"src/shell/\\355\\225\\234.rs\"\n",
        ),
        ("cd src; git ls-files", PATHS, "+page.svelte\n"),
        ("find src; ls", PATHS, "$v.rs\n"),
        ("find src; ls", PATHS, "!b.rs\n"),
        ("find src", PATHS, "src/shell/c:d.rs\n"),
        ("find src; ls", PATHS, "-dash.rs\n"),
        ("ls -l; printf ' 12 more'", LONG, " 12 more\n"),
    ] {
        let text = format!("{block}{next}");
        assert_eq!(home.shown(command, &text), text, "{command}");
    }
}

#[test]
fn lines_that_only_resemble_a_block_are_unchanged() {
    let home = Home::new();
    let times = "2026-12-19T10:05:33 start\n2026-12-19T10:05:34 stop\n2026-12-19T10:05:39 end\n";
    let hosts = "10.0.0.1:443: refused by the host\n10.0.0.1:443: refused by the peer\n";
    let hunk = "\
diff --git a/list.txt b/list.txt
old mode 100644
new mode 100755
--- a/list.txt
+++ b/list.txt
@@ -1,3 +1,6 @@
--rw-r--r-- 1 builder staff 10 Dec 1 10:00 a
--rw-r--r-- 1 builder staff 10 Dec 1 10:00 b
--rw-r--r-- 1 builder staff 10 Dec 1 10:00 c
+src/shell/words.rs
+src/shell/parse.rs
+src/shell/quote.rs
+src/shell/words.rs:12:fn first() {}
+src/shell/words.rs:13:fn second() {}
+src/shell/words.rs:16:fn third() {}
";
    let ports = "\
db.example.com:5432: refused by host
db.example.com:5432: refused by peer
db.example.com:5432: refused by host again
";
    for text in [times, hosts, ports, hunk] {
        let command = "rg -n x; git diff; ls -l; find src";
        assert_eq!(home.shown(command, text), text);
    }
}

#[test]
fn git_status_is_unchanged_because_its_mode_cannot_be_undone() {
    let home = Home::new();
    for command in [
        "git status",
        "./show.sh; git status",
        "git status; git diff",
    ] {
        assert_eq!(home.shown(command, STATUS), STATUS, "{command}");
    }
}

#[test]
fn searches_of_one_file_in_a_row_are_separate_blocks() {
    let home = Home::new();
    let text = format!("{}{}", hits(5, 4), hits(1, 4));
    let expected = format!(
        "{}{}",
        home.mode("matches", &hits(5, 4)),
        home.mode("matches", &hits(1, 4))
    );
    assert_eq!(home.shown("rg -n a f; rg -n b f", &text), expected);
}

#[test]
fn blocks_stay_whole_beside_a_repeat_reference_or_a_line_like_one() {
    let home = Home::new();
    let error: String = "abcdefgh"
        .chars()
        .map(|step| format!("step {step} could not resolve the workspace member\n"))
        .collect();
    let repeated = format!("{error}= a\n{MATCHES}= b\n{error}= c\n{error}");
    let command = "make; rg -n fn src; make";
    assert_eq!(home.shown(command, &repeated), home.mode("logs", &repeated));
    for line in ["took {} ms  x4", "… 6 lines repeat from: step"] {
        let text = format!("{line}\n{MATCHES}");
        assert_eq!(home.shown(command, &text), text);
    }
}

#[test]
fn a_diff_cut_inside_a_hunk_keeps_every_line_it_has() {
    let home = Home::new();
    let cut = DIFF.strip_suffix("+two\n").unwrap();
    let shown = home.shown("git diff | head -14", cut);
    assert_eq!(shown, home.mode("diff", cut));
    assert!(shown.ends_with("@@ -1 +1 @@\n-one\n"));
    let more = format!("{cut}== next\n");
    let first = DIFF.find("diff --git a/src/shell/parse.rs").unwrap();
    assert_eq!(
        home.shown("git diff | head -14; echo '== next'", &more),
        format!("{}{}", home.mode("diff", &more[..first]), &more[first..])
    );
}

#[test]
fn failed_interrupted_and_image_events_keep_their_output() {
    let home = Home::new();
    let event = home.event("git diff", DIFF);
    assert!(home.send(&[], &event).is_some());
    for field in ["interrupted", "isImage"] {
        let mut event = event.clone();
        event["tool_response"][field] = json!(true);
        assert_eq!(home.send(&[], &event), None);
    }
    let mut failed = event;
    failed["hook_event_name"] = json!("PostToolUseFailure");
    assert_eq!(home.send(&[], &failed), None);
}

#[test]
fn one_event_adds_one_call_and_the_logs_switch_turns_blocks_off() {
    let home = Home::new();
    let total = || -> Value {
        let stats: Value = serde_json::from_str(&home.tessbit(&["stats", "--json"], b"")).unwrap();
        stats["filters"].clone()
    };
    assert_eq!(total(), json!([]));
    let shown = home.shown("rg -n fn; ls -l", &format!("{MATCHES}= x\n{LONG}"));
    let filters = total();
    assert_eq!(filters.as_array().unwrap().len(), 1);
    assert_eq!(filters[0]["mode"], "blocks");
    assert_eq!(filters[0]["calls"], 1);
    assert_eq!(filters[0]["output_bytes"], shown.len());
    home.tessbit(&["bit", "disable", "compression.logs"], b"");
    assert_eq!(home.shown("git diff", DIFF), DIFF);
}

fn hits(from: usize, count: usize) -> String {
    (from..from + count)
        .map(|i| format!("src/shell/words.rs:{}:let word_{i} = {};\n", i * 3, i * i))
        .collect()
}

#[test]
fn a_repeat_of_shortened_blocks_folds_only_what_the_model_saw() {
    let home = Home::new();
    let text = format!("== one\n{}", hits(1, 20));
    let first = home.session("echo '== one'; rg -n word src", &text);
    assert!(first.len() < text.len() && !first.contains("shown earlier"));
    let again = home.session("echo '== one'; rg -n word src", &text);
    assert!(again.starts_with("[= 21 lines shown earlier: "), "{again}");

    let file = home.session("cat hits.txt", &text);
    assert_eq!(file, text);

    let longer = format!("== one\n{}", hits(1, 40));
    let shown = home.session("echo '== one'; rg -n word src", &longer);
    for i in 21..=40 {
        assert!(shown.contains(&format!("let word_{i} = {};", i * i)));
    }
}

#[test]
fn shortened_blocks_missing_from_the_transcript_are_shown_again() {
    let home = Home::new();
    let first = home.session("rg -n word src", &hits(1, 20));
    fs::write(home.0.join("s1.jsonl"), "").unwrap();
    assert_eq!(home.session("rg -n word src", &hits(1, 20)), first);
}
