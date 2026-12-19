#![cfg(unix)]
//! Fixtures are real piped `gh pr list --state all --limit 30` and
//! `gh issue list --limit 50` output from this repository (gh 2.x).
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

const PRS: &str = include_str!("fixtures/gh/pr-list.tsv");
const ISSUES: &str = include_str!("fixtures/gh/issue-list.tsv");

fn run(input: &str) -> (String, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-gh-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
        .args(["summarize", "gh-list", "--keep", "full.log"])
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
    let original = dir.join("full.log");
    let original = original.exists().then(|| fs::read(original).unwrap());
    fs::remove_dir_all(&dir).unwrap();
    assert!(result.status.success());
    assert!(result.stderr.is_empty());
    (String::from_utf8(result.stdout).unwrap(), original)
}

#[test]
fn both_lists_keep_every_number_title_and_state_and_save_30_percent() {
    let (mut before, mut after) = (0, 0);
    // Issue rows: number, state, title, labels, time. PR rows: number,
    // title, branch, state, time.
    for (input, title, state) in [(ISSUES, 2, 1), (PRS, 1, 3)] {
        let (short, original) = run(input);
        assert_eq!(original.unwrap(), input.as_bytes());
        let common = short.split(' ').next().unwrap();
        for line in input.lines() {
            let fields: Vec<_> = line.split('\t').collect();
            let stated = ["OPEN ", "CLOSED ", "MERGED ", "DRAFT "]
                .iter()
                .any(|word| fields[title].starts_with(word));
            let shown = if fields[state] == common && !stated {
                format!("\n{} {}", fields[0], fields[title])
            } else {
                format!("\n{} {} {}", fields[0], fields[state], fields[title])
            };
            assert!(short.contains(&shown), "{line}");
        }
        let rows = input.lines().count();
        assert!(short.ends_with(&format!("[{rows} omitted | cat -- full.log]\n")));
        before += tessbit::count_tokens(input).unwrap();
        after += tessbit::count_tokens(&short).unwrap();
    }
    assert!(after * 10 <= before * 7, "{before} -> {after}");
}

#[test]
fn other_output_passes_through_without_a_file() {
    for input in [
        "no open issues in hyunseokjoo/Tessbit\n".to_owned(),
        format!("{PRS}Showing 30 of 186 pull requests\n"),
        ISSUES.replacen("\tOPEN\t", "\topen\t", 1),
        "[{\"number\":1}]\n".to_owned(),
    ] {
        let (short, original) = run(&input);
        assert_eq!(short, input);
        assert!(original.is_none());
    }
}
