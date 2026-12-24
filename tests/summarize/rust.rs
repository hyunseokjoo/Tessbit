#![cfg(unix)]
use crate::sandbox::{TempDir, feed};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Output},
};

struct Dir(TempDir);

impl Dir {
    fn run(&self, bytes: &[u8], name: &str, status: u8) -> Output {
        feed(
            Command::new("bash")
                .args([
                    "-o",
                    "pipefail",
                    "-c",
                    r#"{ cat; exit "$1"; } | "$2" summarize cargo-test --keep "$3""#,
                    "test",
                    &status.to_string(),
                    env!("CARGO_BIN_EXE_tessbit"),
                    name,
                ])
                .current_dir(&*self.0)
                .env("HOME", &*self.0),
            bytes,
        )
    }
}

fn passes() -> String {
    (0..40)
        .map(|i| format!("test panel::test_shortcut_{i} ... ok\n"))
        .collect()
}

fn failing_run() -> String {
    format!(
        "running 41 tests\n{}test panel::test_bounds ... FAILED\n\nfailures:\n\n---- panel::test_bounds stdout ----\nthread 'panel::test_bounds' panicked at src/panel.rs:72:5:\nassertion failed: max < 8\n\nfailures:\n    panel::test_bounds\n\ntest result: FAILED. 40 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
        passes()
    )
}

#[test]
fn ambiguous_rows_and_extra_results_pass_through_without_export() {
    let dir = Dir(TempDir::new());
    for input in [
        failing_run().replacen(
            " ... ok",
            " ... warning: cache unavailable, using fallback ... ok",
            1,
        ),
        failing_run().replacen("\nfailures:", "\ntest extra ... FAILED\nfailures:", 1),
        failing_run().replacen("\nfailures:", "\ntest extra ... ok\nfailures:", 1),
    ] {
        let result = dir.run(input.as_bytes(), "out", 101);
        assert_eq!(result.status.code(), Some(101));
        assert_eq!(result.stdout, input.as_bytes());
        assert!(!dir.0.join("out").exists());
    }
}

#[test]
fn retains_failure_and_recovers_exact_bytes_once() {
    let dir = Dir(TempDir::new());
    let input = failing_run();
    let result = dir.run(input.as_bytes(), "full.log", 101);
    assert_eq!(result.status.code(), Some(101));
    assert!(result.stderr.is_empty());
    let text = String::from_utf8(result.stdout).unwrap();
    assert_eq!(
        text,
        input
            .replace(&passes(), "")
            .replace("failures:\n    panel", "    panel")
            + "[41 omitted | cat -- full.log]\n"
    );
    assert!(tessbit::count_tokens(&input).unwrap() - tessbit::count_tokens(&text).unwrap() >= 417);
    let file = dir.0.join("full.log");
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
    assert_eq!(fs::read(&file).unwrap(), input.as_bytes());
    fs::write(&file, b"existing").unwrap();
    assert_eq!(
        dir.run(input.as_bytes(), "full.log", 0).stdout,
        input.as_bytes()
    );
    assert_eq!(fs::read(&file).unwrap(), b"existing");
}

#[test]
fn restrictive_umask_still_yields_a_readable_file() {
    let dir = Dir(TempDir::new());
    let input = failing_run();
    let result = feed(
        Command::new("bash")
            .args([
                "-c",
                r#"umask 0477; "$1" summarize cargo-test --keep full.log"#,
                "test",
                env!("CARGO_BIN_EXE_tessbit"),
            ])
            .current_dir(&*dir.0)
            .env("HOME", &*dir.0),
        input.as_bytes(),
    );
    assert!(result.stdout.ends_with(b" omitted | cat -- full.log]\n"));
    let file = dir.0.join("full.log");
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&file).unwrap(), input.as_bytes());
}

#[test]
fn success_and_unusable_reference() {
    let dir = Dir(TempDir::new());
    let input = format!("running 40 tests\n{}test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n", passes()).replace('\n', "\r\n");
    for name in ["bad;name", "missing/directory.log", "-n"] {
        assert_eq!(dir.run(input.as_bytes(), name, 0).stdout, input.as_bytes());
    }
    let result = dir.run(input.as_bytes(), "out", 0);
    assert!(result.status.success());
    assert!(result.stdout.ends_with(b"[42 omitted | cat -- out]\n"));
    assert_eq!(fs::read(dir.0.join("out")).unwrap(), input.as_bytes());
}

#[test]
fn preserves_invalid_and_truncated_bytes_without_creating_a_file() {
    let dir = Dir(TempDir::new());
    for input in [
        &b"running 1 test\ntest a ... ok\n"[..],
        b"\xff\n",
        b"opaque text",
    ] {
        assert_eq!(dir.run(input, "out", 0).stdout, input);
    }
    assert!(!dir.0.join("out").exists());
}

#[test]
fn several_suites_become_one_total_and_recover_exact_bytes() {
    let dir = Dir(TempDir::new());
    let passed = format!(
        "\nrunning 40 tests\n{}\ntest result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s\n\n",
        passes()
    );
    let mixed = "     Running tests/mixed.rs (target/debug/deps/mixed-0123456789abcdef)\n\nrunning 2 tests\ntest a ... test b ... ok\nok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    let error = "error: test failed, to rerun pass `--lib`\n";
    let input = format!(
        "     Running tests/one.rs (target/debug/deps/one-0123456789abcdef)\n{passed}{mixed}\n{}{error}   Doc-tests demo\n{passed}",
        failing_run()
    );
    let result = dir.run(input.as_bytes(), "full.log", 101);
    assert_eq!(result.status.code(), Some(101));
    let text = String::from_utf8(result.stdout).unwrap();
    let failure = failing_run()
        .replace(&passes(), "")
        .replace("failures:\n    panel", "    panel");
    let total = "cargo test: pass not confirmed, check any rows above and the exit code; 3 verified suites: 120 passed; 1 failed; 0 ignored; 4 filtered out\n";
    let shown = format!("{mixed}\n{failure}{error}{total}");
    let omitted = input.lines().count() + 1 - shown.lines().count();
    assert_eq!(
        text,
        format!("{shown}[{omitted} omitted | cat -- full.log]\n")
    );
    assert_eq!(fs::read(dir.0.join("full.log")).unwrap(), input.as_bytes());
}

#[test]
fn real_runs_without_a_confirmed_pass_never_say_zero_failed() {
    let dir = Dir(TempDir::new());
    let mut wrong = Vec::new();
    for (name, input, status, counts) in [
        (
            "exit-abort",
            include_str!("../fixtures/cargo/test-exit-abort.log"),
            101,
            "3 verified suites: 3 passed; 0 ignored; 0 filtered out",
        ),
        (
            "exit-abort-stdout",
            include_str!("../fixtures/cargo/test-exit-abort-stdout.log"),
            101,
            "3 verified suites: 3 passed; 0 ignored; 0 filtered out",
        ),
        (
            "pass-stdout",
            include_str!("../fixtures/cargo/test-pass-stdout.log"),
            0,
            "3 verified suites: 3 passed; 0 ignored; 0 filtered out",
        ),
        (
            "quiet-abort",
            include_str!("../fixtures/cargo/test-quiet-abort.log"),
            101,
            "3 verified suites: 3 passed; 0 ignored; 0 filtered out",
        ),
        (
            "then-build-error",
            include_str!("../fixtures/cargo/test-then-build-error.log"),
            101,
            "1 verified suite: 1 passed; 0 ignored; 0 filtered out",
        ),
        (
            "silent-abort",
            include_str!("../fixtures/cargo/test-silent-abort.log"),
            101,
            "3 verified suites: 2 passed; 0 ignored; 0 filtered out",
        ),
        (
            "silent-exit",
            include_str!("../fixtures/cargo/test-silent-exit.log"),
            0,
            "3 verified suites: 2 passed; 0 ignored; 0 filtered out",
        ),
        (
            "silent-argument",
            include_str!("../fixtures/cargo/test-silent-argument.log"),
            101,
            "1 verified suite: 0 passed; 0 ignored; 1 filtered out",
        ),
    ] {
        let result = dir.run(input.as_bytes(), name, status);
        assert_eq!(result.status.code(), Some(status.into()));
        assert_eq!(fs::read(dir.0.join(name)).unwrap(), input.as_bytes());
        let text = String::from_utf8(result.stdout).unwrap();
        let total = text.lines().rev().nth(1).unwrap();
        let expected = format!(
            "cargo test: pass not confirmed, check any rows above and the exit code; {counts}"
        );
        if total != expected {
            wrong.push(format!("{name}: {total}"));
        }
        for line in input.lines().filter(|line| {
            line.starts_with("error")
                || (line.starts_with("     Running ") && line.contains("/deps/mute-"))
        }) {
            assert!(text.lines().any(|shown| shown == line), "{name}: {line}");
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
