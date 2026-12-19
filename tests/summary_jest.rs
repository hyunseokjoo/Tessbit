#![cfg(unix)]
//! Fixtures are real `npx jest` output (29.7.0 and 30.5.2, piped) from 25
//! passing files, one failing file and one file with skip, todo and a
//! `console.warn`.
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

const V29: &str = include_str!("fixtures/jest/v29-mixed.log");
const V30: &str = include_str!("fixtures/jest/v30-mixed.log");

fn run(input: &str) -> (String, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-jest-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new("bash")
        .args([
            "-o",
            "pipefail",
            "-c",
            r#"{ cat; exit 1; } | "$1" summarize jest --keep full.log"#,
            "test",
            env!("CARGO_BIN_EXE_tessbit"),
        ])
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
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stderr.is_empty());
    (String::from_utf8(result.stdout).unwrap(), original)
}

#[test]
fn mixed_runs_keep_failure_warning_and_totals() {
    for (input, omitted, saved) in [(V29, 45, 300), (V30, 20, 100)] {
        let (short, original) = run(input);
        assert_eq!(original.unwrap(), input.as_bytes());
        let stack = "      at Object.toBe (__tests__/panel.test.js:4:22)\n";
        let failure =
            &input[input.find("FAIL ").unwrap()..input.find(stack).unwrap() + stack.len()];
        assert_eq!(short.matches(failure).count(), 1);
        assert!(!short.contains("Summary of all failing tests"));
        assert!(!short.contains("PASS __tests__/tab"));
        let totals = &input[input.find("Test Suites:").unwrap()..];
        assert!(short.ends_with(&format!("{totals}[{omitted} omitted | cat -- full.log]\n")));
        assert_eq!(
            short.contains("deprecated option used"),
            input.contains("deprecated option used")
        );
        let tokens = tessbit::count_tokens;
        let gain = tokens(input).unwrap() - tokens(&short).unwrap();
        assert!(gain >= saved, "{gain}");
    }
}

#[test]
fn watch_cut_and_fake_rows_pass_through_without_a_file() {
    for input in [
        format!("{V29}\nWatch Usage\n › Press a to run all tests.\n"),
        V29[..V29.find("Test Suites:").unwrap()].to_owned(),
        V29.replacen(
            "PASS __tests__/tab0",
            "PASS __tests__/tab0.test.js\nPASS fake",
            1,
        ),
        V29.replace("26 passed, 27 total", "25 passed, 26 total"),
    ] {
        let (short, original) = run(&input);
        assert_eq!(short, input);
        assert!(original.is_none());
    }
}
