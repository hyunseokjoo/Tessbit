#![cfg(unix)]
//! `fixtures/tsc/strict.log` is real `tsc -p .` output (TypeScript 5.9.3 and 7.1.2
//! print the same bytes, stdout piped): two same-named files, a two-line message and 18 repeats.
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

fn run(input: &str) -> (String, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-tsc-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new("bash")
        .args([
            "-o",
            "pipefail",
            "-c",
            r#"{ cat; exit 2; } | "$1" summarize tsc --keep full.log"#,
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
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stderr.is_empty());
    (String::from_utf8(result.stdout).unwrap(), original)
}

const MESSAGE: &str = ": error TS2322: Type 'string' is not assignable to type 'number'.\n";

#[test]
fn benchmark_case_keeps_all_eighteen_positions() {
    let input: String = (1..=18)
        .map(|i| format!("src/panel.ts({i},7){MESSAGE}"))
        .collect();
    let (short, original) = run(&input);
    let positions: String = (1..=18).map(|i| format!("({i},7)")).collect();
    assert_eq!(
        short,
        format!("src/panel.ts{positions}{MESSAGE}[17 omitted | cat -- full.log]\n")
    );
    assert_eq!(original.unwrap(), input.as_bytes());
    let (before, after) = (
        tessbit::count_tokens(&input).unwrap(),
        tessbit::count_tokens(&short).unwrap(),
    );
    // 486 -> 108 when written.
    assert!(before - after >= 250, "{before} -> {after}");
}

#[test]
fn real_output_merges_only_identical_neighbours() {
    let input = include_str!("fixtures/tsc/strict.log");
    let (short, original) = run(input);
    assert_eq!(original.unwrap(), input.as_bytes());
    for dir in ["a", "b"] {
        assert!(short.contains(&format!(
            "ts/{dir}/util.ts(3,26)(4,26): error TS2322: Type 'number' is not assignable to type 'string'.\n"
        )));
        assert!(short.contains(&format!("ts/{dir}/util.ts(7,7): error TS2322: Type 'Map<string, string>' is not assignable to type 'Map<string, number>'.\n  Type")));
    }
    let positions: String = (1..=18).map(|i| format!("({i},14)")).collect();
    assert!(short.contains(&format!("ts/panel.ts{positions}: error TS2322")));
    assert!(short.ends_with("[19 omitted | cat -- full.log]\n"));
}

#[test]
fn same_line_columns_and_duplicates_survive() {
    let input = format!("src/a.ts(4,1){MESSAGE}src/a.ts(4,9){MESSAGE}src/a.ts(4,9){MESSAGE}");
    let (short, _) = run(&input);
    assert!(short.starts_with(&format!("src/a.ts(4,1)(4,9)(4,9){MESSAGE}")));
}

#[test]
fn pretty_color_and_cut_output_pass_through_without_a_file() {
    for input in [
        format!("src/a.ts(1,7){MESSAGE}src/a.ts(2,7){}", MESSAGE.trim_end()),
        "\x1b[96msrc/a.ts\x1b[0m:1:7 - error TS2322: x\n".repeat(2),
        format!("src/a.ts(1,7){MESSAGE}\nFound 1 error.\n"),
    ] {
        let (short, original) = run(&input);
        assert_eq!(short, input);
        assert!(original.is_none());
    }
}
