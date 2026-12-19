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
        "tessbit-json-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new("bash")
        .args([
            "-o",
            "pipefail",
            "-c",
            r#"{ cat; exit "$2"; } | "$1" summarize json --keep full.log"#,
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

#[test]
fn benchmark_json_keeps_every_fact_and_recovers_exact_bytes() {
    let results: Vec<String> = (0..24)
        .map(|i| format!("    {{\n      \"key\": \"K{i:02}\",\n      \"status\": \"ready\",\n      \"ttl\": {i}\n    }}"))
        .collect();
    let input = format!(
        "{{\n  \"results\": [\n{}\n  ],\n  \"error\": {{\n    \"code\": \"E_AUTH_401\",\n    \"detail\": \"keep  spaces\"\n  }}\n}}\n",
        results.join(",\n")
    );
    let (result, original) = run(&input, 0);
    assert_eq!(original.unwrap(), input.as_bytes());
    let text = String::from_utf8(result.stdout).unwrap();
    assert_eq!(
        text,
        "{\"results\":[[\"key\",\"status\",\"ttl\"],[\"K00\",\"ready\",0],\"…22 more\",\
         [\"K23\",\"ready\",23]],\"error\":{\"code\":\"E_AUTH_401\",\"detail\":\"keep  spaces\"}}\n\
         [22 omitted | cat -- full.log]\n"
    );
    assert!(tessbit::count_tokens(&input).unwrap() - tessbit::count_tokens(&text).unwrap() >= 602);
}

#[test]
fn invalid_or_unfoldable_json_passes_through_without_a_file() {
    for input in ["{\"a\": [1, 2, 3, 4, 5]}\n", "{\"a\": \n", "not json\n"] {
        let (result, original) = run(input, 0);
        assert_eq!(result.stdout, input.as_bytes());
        assert!(original.is_none());
    }
}
