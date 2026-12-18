#![cfg(unix)]
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "tessbit-summary-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, bytes: &[u8], name: &str, status: u8) -> Output {
        let mut child = Command::new("bash")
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
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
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
    let dir = Dir::new();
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
    let dir = Dir::new();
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
    let dir = Dir::new();
    let input = failing_run();
    let mut child = Command::new("bash")
        .args([
            "-c",
            r#"umask 0477; "$1" summarize cargo-test --keep full.log"#,
            "test",
            env!("CARGO_BIN_EXE_tessbit"),
        ])
        .current_dir(&dir.0)
        .env("HOME", &dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.stdout.ends_with(b" omitted | cat -- full.log]\n"));
    let file = dir.0.join("full.log");
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&file).unwrap(), input.as_bytes());
}

#[test]
fn success_and_unusable_reference() {
    let dir = Dir::new();
    let input = format!("running 40 tests\n{}test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n", passes()).replace('\n', "\r\n");
    for name in ["bad;name", "missing/directory.log", "-n"] {
        assert_eq!(dir.run(input.as_bytes(), name, 0).stdout, input.as_bytes());
    }
    let result = dir.run(input.as_bytes(), "out", 0);
    assert!(result.status.success());
    assert!(result.stdout.ends_with(b"[40 omitted | cat -- out]\n"));
    assert_eq!(fs::read(dir.0.join("out")).unwrap(), input.as_bytes());
}

#[test]
fn preserves_invalid_and_truncated_bytes_without_creating_a_file() {
    let dir = Dir::new();
    for input in [
        &b"running 1 test\ntest a ... ok\n"[..],
        b"\xff\n",
        b"opaque text",
    ] {
        assert_eq!(dir.run(input, "out", 0).stdout, input);
    }
    assert!(!dir.0.join("out").exists());
}
