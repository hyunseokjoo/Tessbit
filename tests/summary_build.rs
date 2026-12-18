#![cfg(unix)]
//! Fixtures are real `cargo build` and `cargo clippy` output (cargo 1.99.1),
//! with the project path shortened to /work/demo.
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

const WARNING: &str = include_str!("fixtures/cargo/build-warning.log");
const ERROR: &str = include_str!("fixtures/cargo/build-error.log");
const CLIPPY: &str = include_str!("fixtures/cargo/clippy.log");

fn run(kind: &str, input: &str, code: u8) -> (String, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-build-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new("bash")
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
    let result: Output = child.wait_with_output().unwrap();
    let original = dir.join("full.log");
    let original = original.exists().then(|| fs::read(original).unwrap());
    fs::remove_dir_all(&dir).unwrap();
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
        // Real runs save 48% (clippy, 22 rows) to 72% (fresh build, 31 rows).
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
