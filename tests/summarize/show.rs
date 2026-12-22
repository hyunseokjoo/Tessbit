#![cfg(unix)]
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

fn run(input: &str) -> (String, Option<String>) {
    run_kind("git-show", input)
}

fn run_kind(kind: &str, input: &str) -> (String, Option<String>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-git-show-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
        .args(["summarize", kind, "--keep", "full.log"])
        .current_dir(&dir)
        .env("HOME", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    let original = fs::read_to_string(dir.join("full.log")).ok();
    fs::remove_dir_all(&dir).unwrap();
    assert!(result.status.success());
    assert!(result.stderr.is_empty());
    (String::from_utf8(result.stdout).unwrap(), original)
}

const HEADER: &str = "commit 3a1f9c27e4b5d6a7980b1c2d3e4f5a6b7c8d9e0f\n\
    Author: Sam <sam@example.org>\n\
    Date:   Mon Jan 5 10:00:00 2026 +0000\n\
    \n\
    \x20   Fix panel layout\n\
    \x20   \n\
    \x20   Keep the header row when the list is empty.\n\
    \n";

fn file(name: &str, hunk: &str) -> String {
    format!(
        "diff --git a/{name} b/{name}\nindex 9ac712a..bf544b2 100644\n--- a/{name}\n+++ b/{name}\n{hunk}"
    )
}

#[test]
fn two_file_commit_keeps_id_message_hunks_and_changes() {
    let context: String = (1..=6).map(|i| format!(" keep {i}\n")).collect();
    let diff = [
        file(
            "src/panel.rs",
            &format!("@@ -10,13 +10,13 @@ fn panel() {{\n{context}-old row\n+new row\n{context}"),
        ),
        file("src/list.rs", "@@ -1 +1 @@\n-empty()\n+header()\n"),
    ]
    .concat();
    let input = format!("{HEADER}{diff}");
    let (out, original) = run(&input);
    assert_eq!(original.as_deref(), Some(input.as_str()));
    assert_eq!(
        out,
        "Author: Sam <sam@example.org>\nDate:   Mon Jan 5 10:00:00 2026 +0000\n\
         3a1f9c2 Fix panel layout\n    Keep the header row when the list is empty.\n\
         src/panel.rs\n@@ -10,13 +10,13 @@ fn panel() {\n-old row\n+new row\n\
         src/list.rs\n@@ -1 +1 @@\n-empty()\n+header()\n[24 omitted | cat -- full.log]\n"
    );
    let (before, after) = (
        tessbit::count_tokens(&input).unwrap(),
        tessbit::count_tokens(&out).unwrap(),
    );
    assert!(after * 10 < before * 7, "{before} -> {after}");
}

#[test]
fn merges_stats_empty_commits_and_decorations_pass_through() {
    let diff = file("src/a.rs", "@@ -1 +1 @@\n-a\n+b\n");
    for input in [
        HEADER.replacen("Author:", "Merge: 1111111 2222222\nAuthor:", 1)
            + "diff --cc src/a.rs\nindex 1,2..3\n",
        format!("{HEADER} src/a.rs | 2 +-\n 1 file changed\n"),
        HEADER.to_owned(),
        HEADER.replacen("9e0f\n", "9e0f (HEAD -> main)\n", 1) + &diff,
    ] {
        let (out, original) = run(&input);
        assert_eq!(out, input);
        assert_eq!(original, None);
    }
}

#[test]
fn a_patch_cut_by_head_never_hides_the_output_that_follows_it() {
    let context: String = (7..=9)
        .map(|n| format!("     let value_{n} = compute({n});\n"))
        .collect();
    let patch = file("src/a.rs", &format!("@@ -7,9 +7,9 @@\n{context}"));
    let stat = " c.txt    | 1 +\n src/a.rs | 6 +++---\n src/b.rs | 6 +++---\n 3 files changed, 7 insertions(+), 6 deletions(-)\n";
    let input = format!("{HEADER}{patch}{stat}");
    let (out, original) = run(&input);
    assert_eq!(original.as_deref(), Some(input.as_str()));
    assert!(
        out.contains(&format!("{context}{stat}… input ends inside this hunk\n")),
        "{out}"
    );
}

#[test]
fn rows_that_exactly_fill_a_cut_hunk_are_hidden_but_counted_and_kept_in_the_original() {
    let head = "@@ -17,7 +17,7 @@\n";
    let changes = "-    let value_20 = compute(20);\n+    let value_20 = changed(20);\n";
    let lead: String = (17..20)
        .map(|n| format!("     let value_{n} = compute({n});\n"))
        .collect();
    let patch = file(
        "src/a.rs",
        &format!("{head}{lead}{changes}     let value_21 = compute(21);\n"),
    );
    let filling = " M src/a.rs\n M src/b.rs\n";
    for after in ["?? new.txt\n", "--- old.cfg\n+++ new.cfg\n", ""] {
        let diff = format!("{patch}{filling}{after}");
        for (kind, input, omitted) in [
            ("diff", diff.clone(), 10),
            ("git-show", format!("{HEADER}{diff}"), 14),
        ] {
            let (out, original) = run_kind(kind, &input);
            assert_eq!(original.as_deref(), Some(input.as_str()));
            assert!(
                out.ends_with(&format!(
                    "src/a.rs\n{head}{changes}{after}[{omitted} omitted | cat -- full.log]\n"
                )),
                "{out}"
            );
        }
    }
}
