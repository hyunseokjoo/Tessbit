#![cfg(unix)]
//! `v3-*` and `v5-*` fixtures are real `vitest run` output (3.2.7 and 5.1.2,
//! stdout piped) with the project path shortened to /work/app.
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

fn run(input: &str) -> (String, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-vitest-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new("bash")
        .args([
            "-o",
            "pipefail",
            "-c",
            r#"{ cat; exit 1; } | "$1" summarize vitest --keep full.log"#,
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

// The #93 benchmark case.
fn benchmark() -> String {
    let rows: String = (0..25)
        .map(|i| format!(" ✓ src/tab{i}.test.ts (2 tests) 4ms\n"))
        .collect();
    format!(
        " RUN  v3.0.0\n{rows} ❯ src/panel.test.ts (1 test | 1 failed) 12ms\n \
         FAIL  src/panel.test.ts > panel > rejects missing key\n\
         AssertionError: expected 403 to be 401\n ❯ src/panel.test.ts:17:4\n \
         Test Files  1 failed | 25 passed (26)\n      Tests  1 failed | 50 passed (51)\n"
    )
}

#[test]
fn benchmark_case_keeps_every_failure_fact() {
    let input = benchmark();
    let (short, original) = run(&input);
    for fact in [
        "panel > rejects missing key",
        "expected 403 to be 401",
        "src/panel.test.ts:17:4",
        "Tests  1 failed | 50 passed (51)",
        "[25 omitted | cat -- full.log]",
    ] {
        assert!(short.contains(fact), "{fact}");
    }
    assert!(!short.contains('✓'));
    assert_eq!(original.unwrap(), input.as_bytes());
    let saved = tessbit::count_tokens(&input).unwrap() - tessbit::count_tokens(&short).unwrap();
    assert!(saved >= 300, "{saved}");
}

#[test]
fn real_runs_keep_the_report_and_drop_rows_and_timing() {
    // v3: 25 rows, Start at, Duration, 4 frame rows, caret, separator.
    // v5: Start at, Duration, Isolate pair, 4 frame rows, caret, separator.
    for (input, omitted) in [
        (include_str!("fixtures/vitest/v3-failure.log"), 33),
        (include_str!("fixtures/vitest/v5-failure.log"), 10),
    ] {
        let (short, original) = run(input);
        assert_eq!(original.unwrap(), input.as_bytes());
        assert!(short.ends_with(&format!("[{omitted} omitted | cat -- full.log]\n")));
        for kept in [
            " FAIL  src/panel.test.ts > panel > rejects missing key\n\
             AssertionError: expected 403 to be 401 // Object.is equality\n",
            "- 401\n+ 403\n",
            " ❯ src/panel.test.ts:5:22\n      5|     expect(status()).toBe(401);\n\n",
            " Test Files  1 failed | 26 passed (27)\n      Tests  1 failed | 51 passed",
        ] {
            assert!(short.contains(kept), "{kept}");
        }
        assert!(short.contains(" ✓ src/skip.test.ts (3 tests | 2 skipped)") == input.contains('✓'));
        for dropped in ["Start at", "Duration", "Isolate", "[1/1]", "      4|"] {
            assert!(!short.contains(dropped), "{dropped}");
        }
    }
}

#[test]
fn color_watch_and_fake_rows_pass_through_without_a_file() {
    let good = benchmark();
    for input in [
        include_str!("fixtures/vitest/v3-color.log").to_owned(),
        format!("{good}\n Waiting for file changes...\n"),
        good.replace(
            "AssertionError",
            " ✓ src/fake.test.ts (1 test) 1ms\nAssertionError",
        ),
        good.replace("25 passed (26)", "24 passed (25)"),
        good[..good.find(" Test Files").unwrap()].to_owned(),
    ] {
        let (short, original) = run(&input);
        assert_eq!(short, input);
        assert!(original.is_none());
    }
}
