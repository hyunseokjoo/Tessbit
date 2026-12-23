#![cfg(unix)]
use crate::sandbox::{TempDir, feed};
use std::{fs, process::Command};

fn run(input: &str) -> (String, Option<String>) {
    let dir = TempDir::new();
    let result = feed(
        Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(["summarize", "git-log", "--keep", "full.log"])
            .current_dir(&*dir)
            .env("HOME", &*dir),
        input.as_bytes(),
    );
    let original = fs::read_to_string(dir.join("full.log")).ok();
    assert!(result.status.success());
    assert!(result.stderr.is_empty());
    (String::from_utf8(result.stdout).unwrap(), original)
}

fn commit(hash: &str, author: &str, date: &str, message: &str) -> String {
    let message: String = message
        .lines()
        .map(|l| match l {
            "" => "\n".to_owned(),
            l => format!("    {l}\n"),
        })
        .collect();
    format!("commit {hash}\nAuthor: {author}\nDate:   {date}\n\n{message}\n")
}

const DATE: &str = "Mon Jan 5 10:00:00 2026 +0000";

#[test]
fn benchmark_log_keeps_first_and_last_subject_and_recovers_bytes() {
    let input: String = (1..=18)
        .rev()
        .map(|i| {
            commit(
                &format!("{i:040x}"),
                "Sam <sam@example.org>",
                DATE,
                &format!("Fix panel {i:02}"),
            )
        })
        .collect();
    let (out, original) = run(&input);
    assert_eq!(original.as_deref(), Some(input.as_str()));
    let zeros = "0".repeat(38);
    assert_eq!(
        out,
        format!(
            "Author: Sam <sam@example.org>\nDate:   {DATE}\n{zeros}12 Fix panel 18\n\
             … 16 similar\n{zeros}01 Fix panel 01\n[103 omitted | cat -- full.log]\n"
        )
    );
}

#[test]
fn real_shape_keeps_every_commit_body_merge_and_non_ascii() {
    let input = [
        commit(
            "34544a6b1f0e9a1d2c3b4a5f6e7d8c9b0a1f2e3d",
            "Kim <k@x>",
            DATE,
            "Merge branch 'x'\n\nAuthor: not a header\ncommit 1234 inside body",
        )
        .replacen("Author:", "Merge: f8d1699 16421a5\nAuthor:", 1),
        commit(
            "f8d1699aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "Kim <k@x>",
            DATE,
            "한글 제목",
        ),
        commit(
            "16421a5bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "Lee <l@x>",
            "Tue Jan 6 10:00:00 2026 +0000",
            "Fix panel",
        ),
    ]
    .concat();
    let (out, original) = run(&input);
    assert_eq!(original.as_deref(), Some(input.as_str()));
    assert_eq!(
        out,
        format!(
            "Author: Kim <k@x>\nDate:   {DATE}\n34544a6 Merge branch 'x'\nMerge: f8d1699 16421a5\n    \
             Author: not a header\n    commit 1234 inside body\nf8d1699 한글 제목\n\
             Author: Lee <l@x>\nDate:   Tue Jan 6 10:00:00 2026 +0000\n16421a5 Fix panel\n\
             [12 omitted | cat -- full.log]\n"
        )
    );
}

#[test]
fn ambiguous_logs_pass_through_unchanged() {
    let base = commit(&"a1".repeat(20), "Sam <s@x>", DATE, "Add panel\n\nbody");
    let two = format!(
        "{base}{}",
        commit(&"b2".repeat(20), "Sam <s@x>", DATE, "Fix")
    );
    for input in [
        two.replacen(
            &"a1".repeat(20),
            &format!("{} (HEAD -> main)", "a1".repeat(20)),
            1,
        ),
        two.replacen("Author:", "gpg: Signature made Mon\nAuthor:", 1),
        format!("{two}diff --git a/x b/x\n--- a/x\n+++ b/x\n"),
        two.replacen(&format!("Date:   {DATE}\n"), "", 1),
        format!("{} Add panel\n{} Fix\n", "a1".repeat(20), "b2".repeat(20)),
        two.replacen("    Fix\n", "    Fix\n\n src/x.rs | 2 +-\n", 1),
    ] {
        let (out, original) = run(&input);
        assert_eq!(out, input);
        assert_eq!(original, None);
    }
}
