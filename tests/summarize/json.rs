#![cfg(unix)]
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

fn run(input: &str, code: u8) -> (Output, Option<Vec<u8>>) {
    run_with(input, code, "")
}

fn run_with(input: &str, code: u8, existing: &str) -> (Output, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-json-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    if !existing.is_empty() {
        fs::write(dir.join("full.log"), existing).unwrap();
    }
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

fn user() -> String {
    let api = "https://api.example.test/users/sample";
    format!(
        "{{\"login\":\"sample\",\"id\":7,\"url\":\"{api}\",\"html_url\":\"https://example.test/sample\",\
         \"gists_url\":\"{api}/gists{{/gist_id}}\",\"repos_url\":\"{api}/repos\",\"site_admin\":false}}"
    )
}

fn pull_request() -> String {
    let user = user();
    let body = "Folding keeps every number and drops prose. ".repeat(12);
    let api = "https://api.example.test/repos/sample/demo";
    format!(
        "{{\"url\":\"{api}/pulls/9\",\"number\":9,\"state\":\"closed\",\"title\":\"Fold\",\
         \"user\":{user},\"body\":\"{body}\",\"diff_url\":\"{api}/9.diff\",\"patch_url\":\"{api}/9.patch\",\
         \"labels\":[],\"head\":{{\"ref\":\"topic\",\"sha\":\"77aa\",\"user\":{user}}},\
         \"base\":{{\"ref\":\"develop\",\"sha\":\"88bb\",\"user\":{user}}},\"merged\":true,\"additions\":1.50e1}}"
    )
}

#[test]
fn api_object_folds_repeats_urls_and_long_text_in_input_order() {
    let input = pull_request();
    let (result, original) = run(&input, 0);
    assert_eq!(original.unwrap(), input.as_bytes());
    let body = "Folding keeps every number and drops prose. ".repeat(12);
    let expected = format!(
        "{{\"url\":\"https://api.example.test/repos/sample/demo/pulls/9\",\"number\":9,\"state\":\"closed\",\
         \"title\":\"Fold\",\"user\":{{\"login\":\"sample\",\"id\":7,\
         \"url\":\"https://api.example.test/users/sample\",\"html_url\":\"https://example.test/sample\",\
         \"site_admin\":false,\"…urls\":2}},\"body\":\"{}…408 more chars\",\"labels\":[],\
         \"head\":{{\"ref\":\"topic\",\"sha\":\"77aa\",\"user\":{{\"$same\":\"/user\"}}}},\
         \"base\":{{\"ref\":\"develop\",\"sha\":\"88bb\",\"user\":{{\"$same\":\"/user\"}}}},\
         \"merged\":true,\"additions\":1.50e1,\"…urls\":2}}\n[5 omitted | cat -- full.log]\n",
        &body[..120]
    );
    assert_eq!(String::from_utf8(result.stdout).unwrap(), expected);
}

fn unfold(value: &mut serde_json::Value, root: &serde_json::Value) {
    if let Some(path) = value.get("$same").and_then(|path| path.as_str()) {
        *value = root.pointer(path).unwrap().clone();
    }
    match value {
        serde_json::Value::Object(map) => map.values_mut().for_each(|v| unfold(v, root)),
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| unfold(v, root)),
        _ => {}
    }
}

#[test]
fn without_a_saved_original_only_repeats_fold_and_every_value_comes_back() {
    let odd = format!(
        "{{\"a/b~c\":[{{\"d\\\"é\":{}}}],\"again\":{}}}",
        user(),
        user()
    );
    for (input, repeats) in [(pull_request(), 2), (odd, 1)] {
        let (result, original) = run_with(&input, 0, "taken");
        assert_eq!(original.unwrap(), b"taken");
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(text.len() < input.len());
        assert_eq!(text.matches("$same").count(), repeats);
        assert!(!text.contains('…'));
        let root: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut value = root.clone();
        unfold(&mut value, &root);
        assert_eq!(
            value,
            serde_json::from_str::<serde_json::Value>(&input).unwrap()
        );
    }
}

#[test]
fn ambiguous_references_requested_text_and_errors_stay_exact() {
    let user = user();
    let body = "A requested body is most of the document. ".repeat(40);
    let message = "The server refused the request and says why. ".repeat(8);
    for input in [
        format!("{{\"$same\":1,\"a\":[{user}],\"b\":[{user}]}}\n"),
        format!("{{\"\\u0024same\":1,\"a\":[{user}],\"b\":[{user}]}}\n"),
        format!("{{\"a\":[{user}],\"a\":1,\"b\":[{user}]}}\n"),
    ] {
        let (result, original) = run_with(&input, 0, "taken");
        assert_eq!(result.stdout, input.as_bytes());
        assert_eq!(original.unwrap(), b"taken");
    }
    for input in [
        format!("{{\"title\":\"t\",\"body\":\"{body}\"}}\n"),
        format!("{{\"error\":{{\"message\":\"{message}\",\"id\":\"{message}\"}}}}\n"),
        format!("{{\"code\":5,\"message\":\"{message}\",\"errors\":[\"{message}\"]}}\n"),
        "{\"message\":\"Not Found\",\"documentation_url\":\"https://docs.example.test/rest\",\"status\":\"404\"}\n".to_owned(),
        format!("{}1{}\n", "[".repeat(30_000), "]".repeat(30_000)),
    ] {
        let (result, original) = run(&input, 0);
        assert_eq!(result.stdout, input.as_bytes());
        assert!(original.is_none());
    }
}

#[test]
fn json_rows_fold_inside_other_output_and_other_rows_keep_their_bytes() {
    let row = pull_request();
    let short = r#"{"a":[1, 2, 3, 4, 5, 6, 7, 8, 9]}"#;
    let input = format!("start  \r\n{short}\n  {row}\r\n{{broken\n{row}\n\ndone");
    let (result, original) = run(&input, 0);
    assert_eq!(original.unwrap(), input.as_bytes());
    let text = String::from_utf8(result.stdout).unwrap();
    let folded = String::from_utf8(run(&row, 0).0.stdout).unwrap();
    let folded = folded.lines().next().unwrap();
    assert_eq!(
        text,
        format!(
            "start  \r\n{short}\n  {folded}\r\n{{broken\n{folded}\n\ndone\n\
             [10 omitted | cat -- full.log]\n"
        )
    );
}
