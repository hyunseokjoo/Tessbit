#![cfg(unix)]
use crate::sandbox::{TempDir, feed};
use std::{
    fs,
    process::{Command, Output},
};

fn run(input: &str, code: u8) -> (Output, Option<Vec<u8>>) {
    let dir = TempDir::new();
    let result = feed(
        Command::new("bash")
            .args([
                "-o",
                "pipefail",
                "-c",
                r#"{ cat; exit "$2"; } | "$1" summarize logs --keep full.log"#,
                "test",
                env!("CARGO_BIN_EXE_tessbit"),
                &code.to_string(),
            ])
            .current_dir(&*dir)
            .env("HOME", &*dir),
        input.as_bytes(),
    );
    let original = dir.join("full.log");
    let original = original.exists().then(|| fs::read(original).unwrap());
    assert_eq!(result.status.code(), Some(i32::from(code)));
    assert!(result.stderr.is_empty());
    (result, original)
}

#[test]
fn benchmark_logs_keep_every_fact_and_recover_exact_bytes() {
    let timed: String = (0..45)
        .map(|s| format!("2026-01-01T00:00:{s:02}Z INFO waiting for worker 14\n"))
        .collect();
    let timed = format!("{timed}ERROR E_TIMEOUT\n");
    let (result, original) = run(&timed, 1);
    assert_eq!(original.unwrap(), timed.as_bytes());
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "2026-01-01T00:00:00Z INFO waiting for worker 14\n… 43 similar\n\
         2026-01-01T00:00:44Z INFO waiting for worker 14\nERROR E_TIMEOUT\n\
         [43 omitted | cat -- full.log]\n"
    );
    let repeated = format!(
        "{}WARN 3 warnings\nERROR E_IO at src/io.rs:19\n",
        "INFO waiting for worker 14\n".repeat(50)
    );
    let (result, original) = run(&repeated, 7);
    assert_eq!(original.unwrap(), repeated.as_bytes());
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "INFO waiting for worker 14 ×50\nWARN 3 warnings\nERROR E_IO at src/io.rs:19\n\
         [49 omitted | cat -- full.log]\n"
    );
}

#[test]
fn nothing_to_fold_passes_through_without_a_file() {
    let input = "INFO start\nERROR E_IO at src/io.rs:19\nERROR E_IO at src/io.rs:27\n";
    let (result, original) = run(input, 0);
    assert_eq!(result.stdout, input.as_bytes());
    assert!(original.is_none());
}
