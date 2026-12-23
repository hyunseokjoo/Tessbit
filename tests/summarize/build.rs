#![cfg(unix)]
use crate::sandbox::{TempDir, feed};
use std::{fs, process::Command};

const WARNING: &str = include_str!("../fixtures/cargo/build-warning.log");
const ERROR: &str = include_str!("../fixtures/cargo/build-error.log");
const CLIPPY: &str = include_str!("../fixtures/cargo/clippy.log");

fn run(kind: &str, input: &str, code: u8) -> (String, Option<Vec<u8>>) {
    let dir = TempDir::new();
    let result = feed(
        Command::new("bash")
            .args([
                "-o",
                "pipefail",
                "-c",
                r#"{ cat; exit "$3"; } | "$1" summarize "$2" --keep full.log"#,
                "test",
                env!("CARGO_BIN_EXE_tessbit"),
                kind,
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
    (String::from_utf8(result.stdout).unwrap(), original)
}

fn without_progress(input: &str) -> String {
    input
        .lines()
        .filter(|line| {
            ![
                "   Compiling ",
                "    Checking ",
                "    Blocking ",
                "     Locking ",
                "      Adding ",
            ]
            .iter()
            .any(|verb| line.starts_with(verb))
        })
        .map(|line| format!("{line}\n"))
        .collect()
}

#[test]
fn success_failure_and_clippy_keep_every_diagnostic() {
    for (kind, input, code, rows) in [
        ("cargo-build", WARNING, 0, 31),
        ("cargo-build", ERROR, 101, 29),
        ("cargo-clippy", CLIPPY, 0, 22),
    ] {
        let (short, original) = run(kind, input, code);
        assert_eq!(
            short,
            without_progress(input) + &format!("[{rows} omitted | cat -- full.log]\n")
        );
        assert_eq!(original.unwrap(), input.as_bytes());
        let before = tessbit::count_tokens(input).unwrap();
        let after = tessbit::count_tokens(&short).unwrap();
        assert!(after * 5 < before * 3, "{kind}: {after} of {before}");
    }
}

#[test]
fn rows_inside_a_diagnostic_survive() {
    let fake = "   Compiling fake v1.0.0\n";
    let found = "found `&str`\n";
    let input = ERROR.replacen(found, &format!("{found}{fake}"), 1);
    let (short, _) = run("cargo-build", &input, 101);
    assert!(short.contains(&format!("{found}{fake}\nerror[")));
}

#[test]
fn incomplete_mixed_and_unusable_output_passes_through() {
    let cut = &ERROR[..ERROR.find("error[").unwrap()];
    let ran = WARNING.to_owned() + "     Running `target/debug/demo`\n{\"width\":4}\n";
    for input in [cut, &ran, "    Finished `dev` profile in 0.1s\n"] {
        let (short, original) = run("cargo-build", input, 0);
        assert_eq!(short, input);
        assert!(original.is_none());
    }
}
