#![cfg(unix)]
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

fn run(input: &str, code: u8) -> (Output, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-pytest-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new("bash")
        .args([
            "-o",
            "pipefail",
            "-c",
            r#"{ cat; exit "$2"; } | "$1" summarize pytest --keep full.log"#,
            "test",
            env!("CARGO_BIN_EXE_tessbit"),
            &code.to_string(),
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
    assert_eq!(result.status.code(), Some(i32::from(code)));
    assert!(result.stderr.is_empty());
    (result, original)
}

fn passes() -> String {
    (0..30)
        .map(|i| format!("tests/test_api.py::test_param[{i}] PASSED\n"))
        .collect()
}

#[test]
fn complete_success_and_uncertain_output() {
    let input = format!(
        "===== test session starts =====\ncollected 30 items\n\n{}===== 30 passed in 0.01s =====\n",
        passes()
    );
    let (result, original) = run(&input, 0);
    assert_eq!(
        result.stdout,
        b"30 passed\n[33 omitted | cat -- full.log]\n"
    );
    assert_eq!(original.unwrap(), input.as_bytes());
    for malformed in [
        input.replace("30 passed", "3 passed"),
        input.replace(" PASSED", " warning: cache unavailable PASSED"),
        input.replacen("PASSED", "\x1b[32mPASSED\x1b[0m", 1),
        input.replace(
            "===== 30 passed",
            "a.py::test_extra FAILED\n===== 30 passed",
        ),
        input.split_once("===== 30 passed").unwrap().0.to_owned(),
    ] {
        let (out, file) = run(&malformed, 2);
        assert_eq!(out.stdout, malformed.as_bytes());
        assert!(file.is_none());
    }
}

#[test]
fn keeps_the_diagnostic_warning_count_and_failing_status() {
    let rows = passes();
    let input = format!(
        "============================= test session starts ==============================\n\
         collected 31 items\n\n{rows}tests/test_api.py::test_empty FAILED\n\n\
         ================ FAILURES ================\n\
         ________________ test_empty ________________\nE   AssertionError: missing uid\n\
         tests/test_api.py:42: AssertionError\n================ short test summary info ================\n\
         FAILED tests/test_api.py::test_empty - AssertionError: missing uid\n\
         ================= 1 failed, 30 passed, 2 warnings in 0.20s =================\n"
    );
    let (result, original) = run(&input, 1);
    assert_eq!(original.unwrap(), input.as_bytes());
    let text = String::from_utf8(result.stdout).unwrap();
    assert_eq!(
        text,
        "tests/test_api.py::test_empty FAILED\n________________ test_empty ________________\n\
         E   AssertionError: missing uid\ntests/test_api.py:42: AssertionError\n\
         1 failed, 30 passed, 2 warnings\n[37 omitted | cat -- full.log]\n"
    );
    assert!(tessbit::count_tokens(&input).unwrap() - tessbit::count_tokens(&text).unwrap() >= 421);
}
