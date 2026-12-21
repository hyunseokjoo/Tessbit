#![cfg(unix)]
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
        "\nTests 1 failed | 50 passed (51)\n",
        "[27 omitted | cat -- full.log]",
    ] {
        assert!(short.contains(fact), "{fact}");
    }
    assert!(!short.contains('✓'));
    assert_eq!(original.unwrap(), input.as_bytes());
    let saved = tessbit::count_tokens(&input).unwrap() - tessbit::count_tokens(&short).unwrap();
    assert!(saved >= 300, "{saved}");
}

#[test]
fn real_runs_keep_only_the_facts_of_each_failure() {
    let panel = "FAIL src/panel.test.ts > panel > rejects missing key\n\
                 AssertionError: expected 403 to be 401 // Object.is equality\n\
                 ❯ src/panel.test.ts:5:22\n";
    let totals = "Test Files 1 failed | 26 passed (27)\n\
                  Tests 1 failed | 51 passed | 1 skipped | 1 todo (54)\n";
    for (input, expected) in [
        (
            include_str!("../fixtures/vitest/v3-failure.log"),
            format!(
                " ✓ src/skip.test.ts (3 tests | 2 skipped) 2ms\n{panel}{totals}\
                 [54 omitted | cat -- full.log]\n"
            ),
        ),
        (
            include_str!("../fixtures/vitest/v5-failure.log"),
            format!("{panel}{totals}[32 omitted | cat -- full.log]\n"),
        ),
        (
            include_str!("../fixtures/vitest/v5-two-files.log"),
            "FAIL src/panel.test.ts > panel > rejects missing key\n\
             AssertionError: expected 403 to be 401 // Object.is equality\n\
             ❯ src/panel.test.ts:9:24\n\
             FAIL src/user.test.ts > user > profile > keeps name\n\
             AssertionError: expected { name: 'Ann', age: 3 } to deeply equal { name: 'Ann', age: 4 }\n\
             ❯ src/user.test.ts:6:39\n\
             Test Files 2 failed | 20 passed (22)\n\
             Tests 2 failed | 42 passed (44)\n\
             [52 omitted | cat -- full.log]\n"
                .to_owned(),
        ),
        (
            include_str!("../fixtures/vitest/v5-errors.log"),
            "FAIL probe/a.test.ts > throws\n\
             TypeError: bad input\n\
             ❯ boom probe/lib.ts:2:9\n\
             ❯ probe/a.test.ts:4:10\n \
             FAIL  probe/a.test.ts > snap\n\
             Error: Snapshot `snap 1` mismatched\n\n\
             - Expected\n+ Received\n\n\
             - \"other\"\n+ \"line1\n+ line2\"\n\n \
             ❯ probe/a.test.ts:7:26\n      \
             7|   expect(\"line1\\nline2\").toMatchInlineSnapshot(`\"other\"`);\n\n \
             FAIL  probe/a.test.ts > multi\n\
             Error: first line\n\
             second line\n \
             ❯ probe/a.test.ts:10:9\n     \
             10|   throw new Error(\"first line\\nsecond line\");\n\n \
             FAIL  probe/a.test.ts > snapfile\n\
             Error: Snapshot `snapfile 1` mismatched\n\n\
             - Expected\n+ Received\n\n  \
             {\n-   \"a\": 2,\n+   \"a\": 1,\n  }\n\n \
             ❯ probe/a.test.ts:13:18\n     \
             13|   expect({a: 1}).toMatchSnapshot();\n\n  \
             Snapshots  2 failed\n\
             Test Files 1 failed (1)\n\
             Tests 4 failed (4)\n\
             [44 omitted | cat -- full.log]\n"
                .to_owned(),
        ),
    ] {
        let (short, original) = run(input);
        assert_eq!(original.unwrap(), input.as_bytes());
        assert_eq!(short, expected);
    }
}

#[test]
fn color_watch_and_fake_rows_pass_through_without_a_file() {
    let good = benchmark();
    for input in [
        include_str!("../fixtures/vitest/v3-color.log").to_owned(),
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
