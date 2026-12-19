use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};
use tessbit::count_tokens;

fn write(path: &Path, rows: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = rows.iter().map(|r| format!("{r}\n")).collect::<String>();
    fs::write(path, body).unwrap();
}

fn assistant(id: &str, at: &str, usage: [u64; 6], content: Value) -> Value {
    let [input, write, hour, read, output, _] = usage;
    json!({"type": "assistant", "timestamp": at, "message": {"id": id, "content": content, "usage": {
        "input_tokens": input, "cache_creation_input_tokens": write,
        "cache_creation": {"ephemeral_1h_input_tokens": hour, "ephemeral_5m_input_tokens": write - hour},
        "cache_read_input_tokens": read, "output_tokens": output}}})
}

fn result(id: &str, content: Value) -> Value {
    json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": content}]}})
}

const BASH_OUT: &str = "SECRET_BODY line one\nSECRET_BODY line two\n";
const READ_OUT: &str = "SECRET_FILE contents";
const CODEX_OUT: &str = "SECRET_CODEX_OUT done";

fn fixture() -> PathBuf {
    let root = std::env::temp_dir().join(format!("tessbit-audit-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let projects = root.join(".claude/projects/-secret-project");
    let bash = json!([{"type": "tool_use", "id": "t1", "name": "Bash",
        "input": {"command": "cd /secret/path && git status --short SECRET_ARG"}}]);
    let read = json!([{"type": "tool_use", "id": "t2", "name": "Read",
        "input": {"file_path": "/secret/file"}}]);
    write(
        &projects.join("s1.jsonl"),
        &[
            assistant("m0", "2099-01-01T00:00:00.000Z", [0; 6], json!([])),
            json!({"type": "user", "message": {"content": "SECRET_PROMPT"}}),
            assistant(
                "m1",
                "2099-01-01T00:00:00.000Z",
                [10, 1000, 600, 0, 50, 0],
                json!([{"type": "text", "text": "SECRET_REPLY"}]),
            ),
            assistant(
                "m1",
                "2099-01-01T00:00:00.000Z",
                [10, 1000, 600, 0, 50, 0],
                bash,
            ),
            result("t1", json!(BASH_OUT)),
            assistant(
                "m2",
                "2099-01-01T00:05:00.000Z",
                [0, 100, 0, 1010, 20, 0],
                read,
            ),
            result("t2", json!([{"type": "text", "text": READ_OUT}])),
            assistant(
                "m3",
                "2099-01-01T00:10:01.000Z",
                [0, 200, 200, 210_000, 10, 0],
                json!([]),
            ),
            result("t1", json!(BASH_OUT)),
            result("t3", json!("a".repeat(200) + &" ".repeat(1_000_000))),
            assistant("m8", "", [1, 0, 0, 0, 1, 0], json!([])),
            json!({"type": "system", "subtype": "compact_boundary"}),
            assistant(
                "m4",
                "2099-01-01T02:00:00.000Z",
                [5, 300, 300, 0, 10, 0],
                json!([]),
            ),
        ],
    );
    write(
        &projects.join("s1/subagents/agent-a.jsonl"),
        &[assistant(
            "m5",
            "2099-01-01T00:02:00.000Z",
            [0, 500, 0, 0, 5, 0],
            json!([]),
        )],
    );
    fs::OpenOptions::new()
        .append(true)
        .open(projects.join("s1.jsonl"))
        .unwrap()
        .write_all(b"{\"type\":\"assistant\",\"x\":\"\\ud83d\"}\n")
        .unwrap();
    write(
        &projects.join("stale.jsonl"),
        &[assistant(
            "m7",
            "2000-01-01T00:00:00.000Z",
            [9, 9, 0, 9_000_000, 9, 0],
            json!([]),
        )],
    );
    let old = projects.join("old.jsonl");
    write(
        &old,
        &[assistant(
            "m9",
            "2026-11-01T00:00:00.000Z",
            [9, 9, 0, 9_000_000, 9, 0],
            json!([]),
        )],
    );
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(30 * 86_400))
        .unwrap();
    let usage = |id: &str, at: &str, input: u64, cached: u64, output: u64| {
        json!({"type": "token_usage_record", "timestamp": at, "payload": {"response_id": id,
            "usage": {"input_tokens": input, "cached_input_tokens": cached, "cache_write_input_tokens": 0, "output_tokens": output}}})
    };
    write(
        &root.join(".codex/sessions/2026/12/01/rollout.jsonl"),
        &[
            json!({"type": "session_meta", "payload": {"source": "exec", "cwd": "/secret/codex"}}),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": "SECRET_SCRIPT"}}),
            usage("x1", "2099-01-01T00:00:00.000Z", 100, 40, 3),
            usage("x1", "2099-01-01T00:00:00.000Z", 100, 40, 3),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": [{"type": "input_text", "text": CODEX_OUT}]}}),
            usage("x2", "2099-01-01T00:00:10.000Z", 200, 150, 4),
            json!({"type": "compacted", "payload": {"message": "SECRET_SUMMARY"}}),
            usage("x3", "2099-01-01T00:00:20.000Z", 50, 0, 1),
        ],
    );
    root
}

fn audit(root: &Path, config: Option<&Path>, args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
    command
        .arg("audit")
        .args(args)
        .env_clear()
        .env("HOME", root)
        .env("USERPROFILE", root);
    if let Some(config) = config {
        command.env("CLAUDE_CONFIG_DIR", config);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    String::from_utf8(output.stdout).unwrap()
}

fn tokens(rows: &Value) -> Vec<(String, u64)> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let name = r.get("kind").or(r.get("name")).unwrap();
            (
                name.as_str().unwrap().to_owned(),
                r["tokens"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn named(pairs: &[(&str, u64)]) -> Vec<(String, u64)> {
    pairs.iter().map(|(n, t)| ((*n).to_owned(), *t)).collect()
}

#[test]
fn audit_matches_hand_computed_tables_and_leaks_nothing() {
    let root = fixture();
    let config = root.join("profile");
    fs::create_dir_all(&config).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join(".claude/projects"), config.join("projects")).unwrap();
    let report: Value = serde_json::from_str(&audit(&root, Some(&config), &["--json"])).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["days"], 14);
    let claude = &report["providers"][0];
    assert_eq!(claude["provider"], "claude");
    assert_eq!(claude["files"], 3);
    assert_eq!(
        claude["skipped"],
        json!({"unparsed_lines": 1, "uncounted_results": 1, "undated_calls": 1})
    );
    assert_eq!(claude["calls"], 5);
    assert_eq!(claude["input_tokens"], 213_125);
    assert_eq!(
        tokens(&claude["cost"]),
        named(&[
            ("input", 15),
            ("cache_write_5m", 1000),
            ("cache_write_1h", 1100),
            ("cache_read", 211_010),
            ("output", 95),
        ])
    );
    let cost = claude["cost"].as_array().unwrap();
    let percent = |row: &Value| row["percent"].as_f64().unwrap();
    assert!((percent(&cost[1]) - 100.0 * 1250.0 / 25_041.0).abs() < 1e-9);
    assert!((percent(&cost[4]) - 100.0 * 475.0 / 25_041.0).abs() < 1e-9);

    let (bash, read) = (
        count_tokens(BASH_OUT).unwrap(),
        count_tokens(READ_OUT).unwrap(),
    );
    let lifetime = 2 * bash + read;
    assert_eq!(
        tokens(&claude["input_composition"]),
        named(&[
            ("fixed_prefix", 3835),
            ("tool_results", lifetime),
            ("other", 213_125 - 3835 - lifetime),
        ])
    );
    assert_eq!(
        claude["tool_results"],
        json!([
            {"name": "Bash git status", "results": 1, "tokens": bash, "lifetime_tokens": 2 * bash,
             "percent": 100.0 * (2 * bash) as f64 / 213_125.0},
            {"name": "Read", "results": 1, "tokens": read, "lifetime_tokens": read,
             "percent": 100.0 * read as f64 / 213_125.0},
        ])
    );
    let context = &claude["context"];
    assert_eq!(
        (context["median"].as_u64(), context["p90"].as_u64()),
        (Some(1010), Some(210_200))
    );
    let over = context["over"].as_array().unwrap();
    for (row, beyond) in over.iter().zip([110_200.0, 60_200.0, 10_200.0]) {
        assert_eq!(row["calls_percent"], 20.0);
        assert!(
            (row["tokens_beyond_percent"].as_f64().unwrap() - 100.0 * beyond / 213_125.0).abs()
                < 1e-9
        );
    }
    assert_eq!(
        tokens(&claude["cache_writes"]),
        named(&[
            ("session_start", 1000),
            ("subagent_start", 500),
            ("idle_5m", 200),
            ("idle_1h", 300),
            ("other", 100),
        ])
    );

    let codex = &report["providers"][1];
    assert_eq!(
        (codex["files"].as_u64(), codex["calls"].as_u64()),
        (Some(1), Some(3))
    );
    assert_eq!(
        tokens(&codex["cost"]),
        named(&[
            ("input", 160),
            ("cache_write_5m", 0),
            ("cache_write_1h", 0),
            ("cache_read", 190),
            ("output", 8),
        ])
    );
    let out = count_tokens(CODEX_OUT).unwrap();
    assert_eq!(
        tokens(&codex["input_composition"]),
        named(&[
            ("fixed_prefix", 250),
            ("tool_results", out),
            ("other", 100 - out)
        ])
    );
    assert_eq!(codex["tool_results"][0]["name"], "exec");
    assert_eq!(
        codex["skipped"],
        json!({"unparsed_lines": 0, "uncounted_results": 0, "undated_calls": 0})
    );

    let text = audit(&root, None, &[]);
    assert!(text.contains("Bash git status"));
    assert!(text.contains(
        "Skipped: 1 unparsed lines, 1 tool results the tokenizer could not count, 1 calls without a timestamp"
    ));
    for output in [text, report.to_string()] {
        for secret in ["SECRET", "/secret", root.to_str().unwrap()] {
            assert!(!output.contains(secret), "{secret} leaked");
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn results_with_the_same_id_in_different_files_count_separately() {
    let root = std::env::temp_dir().join(format!("tessbit-audit-fork-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let session = root.join(".claude/projects/p/s.jsonl");
    let spawn = json!([{"type": "tool_use", "id": "t1", "name": "Agent", "input": {}}]);
    write(
        &session,
        &[
            assistant(
                "m1",
                "2099-01-01T00:00:00Z",
                [0, 100, 0, 0, 1, 0],
                spawn.clone(),
            ),
            result("t1", json!(BASH_OUT)),
            assistant(
                "m2",
                "2099-01-01T00:01:00Z",
                [0, 0, 0, 200, 1, 0],
                json!([]),
            ),
        ],
    );
    write(
        &root.join(".claude/projects/p/s/subagents/agent-f.jsonl"),
        &[
            assistant("m1", "2099-01-01T00:00:00Z", [0, 100, 0, 0, 1, 0], spawn),
            result("t1", json!(READ_OUT)),
            assistant(
                "f1",
                "2099-01-01T00:00:30Z",
                [0, 0, 0, 150, 1, 0],
                json!([]),
            ),
            assistant(
                "f2",
                "2099-01-01T00:00:40Z",
                [0, 0, 0, 160, 1, 0],
                json!([]),
            ),
        ],
    );
    let report: Value = serde_json::from_str(&audit(&root, None, &["--json"])).unwrap();
    let (bash, read) = (
        count_tokens(BASH_OUT).unwrap(),
        count_tokens(READ_OUT).unwrap(),
    );
    assert_eq!(
        report["providers"][0]["tool_results"][0],
        json!({"name": "Agent", "results": 2, "tokens": bash + read,
               "lifetime_tokens": bash + 2 * read, "percent": 100.0 * (bash + 2 * read) as f64 / 610.0})
    );
    let _ = fs::remove_dir_all(&root);
}
