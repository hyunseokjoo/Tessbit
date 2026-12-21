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

const SYS: &str = "You are SECRET_SYSTEM.\n";
const MEMORY: &str = "# Memory\nSECRET_MEMORY_RULES\n";
const CHUNK0: &str = "<system-reminder>\nCodebase and user instructions are shown below.\n";
const CHUNK1: &str = "/secret/CLAUDE.md (project instructions):\nSECRET_CLAUDE_MD\n";
const MEMORY_FILE: &str =
    "Contents of /secret/MEMORY.md (auto-memory):\nSECRET_MEMORY\n</system-reminder>";
const HOOK: &str = "SessionStart:startup hook success: SECRET_HOOK\n\n";
const SKILLS: &str = "The following skills are available for use with the Skill tool:\n\n- pstack:tdd: SECRET_SKILL_DESC\n- plain: SECRET_SKILL_DESC\n\n";
const AGENTS: &str = "Available agent types for the Agent tool:\n- pstack:poteto-agent: SECRET_AGENT_DESC\n- general-purpose: SECRET_AGENT_DESC\n\n";
const DEFERRED: &str = "The following deferred tools are now available via ToolSearch:\nmcp__srv__other\nmcp__idle__x\nWebFetch\n";
const PROMPT: &str = "SECRET_PROMPT";
const BASE: &str = "You are Codex, SECRET_BASE";
const CSKILLS: &str = "<skills_instructions>\n- `r0` = `/secret/skills`\n- pstack:tdd: SECRET (file: r0/x/SKILL.md)\n- imagegen: SECRET (file: r0/y)\n</skills_instructions>";
const CTOOLS: &str =
    "<tools>\n- mcp__node_repl: SECRET\n- mcp__codex_apps__gmail: SECRET\n</tools>";
const ROLE: &str = "<multi_agent_role>SECRET_ROLE</multi_agent_role>";
const DEV: &str = "SECRET_DEV";
const AGENTS_MD: &str = "# AGENTS.md instructions\nSECRET_AGENTS_MD";
const ENV: &str = "<environment_context>SECRET_ENV</environment_context>";

fn n(text: &str) -> u64 {
    count_tokens(text).unwrap()
}

fn spread(prefix: u64, parts: &[(&'static str, u64)]) -> Vec<(&'static str, u64)> {
    let total = parts.iter().map(|p| p.1).sum::<u64>();
    let mut out = parts
        .iter()
        .map(|&(name, p)| (name, prefix * p / total))
        .collect::<Vec<_>>();
    let left = prefix - out.iter().map(|p| p.1).sum::<u64>();
    let largest = parts.iter().map(|p| p.1).max().unwrap();
    let i = parts.iter().position(|p| p.1 == largest).unwrap();
    out[i].1 += left;
    out
}

fn by_name<'a>(rows: &'a Value, name: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing"))
}

fn listed(rows: &Value) -> Vec<(String, u64, u64, u64)> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["name"].as_str().unwrap().to_owned(),
                r["sessions"].as_u64().unwrap(),
                r["median"].as_u64().unwrap(),
                r["calls"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn rows4(rows: &[(&str, u64, u64, u64)]) -> Vec<(String, u64, u64, u64)> {
    rows.iter()
        .map(|&(name, a, b, c)| (name.to_owned(), a, b, c))
        .collect()
}

fn check_components(
    composition: &Value,
    expected: &[(&'static str, u64)],
    prefix: u64,
    costs: &[(&str, f64)],
    cost_total: f64,
) {
    let components = &composition["components"];
    let mut sum = 0;
    for row in components.as_array().unwrap() {
        let name = row["name"].as_str().unwrap();
        let want = expected
            .iter()
            .filter(|e| e.0 == name)
            .map(|e| e.1)
            .sum::<u64>();
        assert_eq!(row["tokens"].as_u64().unwrap(), want, "{name}");
        sum += want;
    }
    assert_eq!(sum, prefix);
    for &(name, cost) in costs {
        let got = by_name(components, name)["cost_percent"].as_f64().unwrap();
        assert!((got - 100.0 * cost / cost_total).abs() < 1e-9, "{name}");
    }
}

#[test]
fn prefix_composition_matches_hand_computed_split_and_leaks_nothing() {
    let root = std::env::temp_dir().join(format!("tessbit-audit-prefix-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let projects = root.join(".claude/projects/p");
    let bash_tool = json!({"name": "Bash", "description": "SECRET_TOOL_DESC", "input_schema": {"type": "object"}});
    let mcp_tool =
        json!({"name": "mcp__srv__do", "description": "SECRET_MCP_DESC", "input_schema": {}});
    let mcp_added = json!({"name": "mcp__srv__added", "description": "SECRET_ADDED_DESC"});
    let at = "2099-01-01T00:00:00Z";
    let uses = json!([
        {"type": "tool_use", "id": "u1", "name": "Skill", "input": {"skill": "pstack:tdd"}},
        {"type": "tool_use", "id": "u2", "name": "Agent", "input": {"subagent_type": "pstack:poteto-agent", "prompt": "SECRET_TASK"}},
        {"type": "tool_use", "id": "u3", "name": "mcp__srv__do", "input": {}},
        {"type": "tool_use", "id": "u4", "name": "Bash", "input": {"command": "ls /secret"}},
    ]);
    write(
        &projects.join("main.jsonl"),
        &[
            json!({"type": "api-request-shape", "shapeHash": "S1", "shape": {
                "system": [{"type": "text", "text": format!("{SYS}{MEMORY}")}],
                "tools": [bash_tool, mcp_tool]}}),
            json!({"type": "api-request-blob", "hash": "B1", "message": {"role": "user", "content": [
                {"type": "text", "text": format!("{CHUNK0}\nContents of {CHUNK1}{MEMORY_FILE}")},
                {"type": "text", "text": PROMPT}]}}),
            json!({"type": "api-request-blob", "hash": "B2", "message": {"role": "system", "content": [
                {"type": "text", "text": format!("{HOOK}{SKILLS}{AGENTS}{DEFERRED}")},
                {"type": "tool_addition", "tool": {"type": "tool_definition", "definition": mcp_added}}]}}),
            json!({"type": "user", "uuid": "q1", "timestamp": at, "message": {"content": "<command-message>pstack:tdd</command-message>\n<command-name>/pstack:tdd</command-name>"}}),
            json!({"type": "user", "uuid": "q1", "timestamp": at, "message": {"content": "<command-message>pstack:tdd</command-message>\n<command-name>/pstack:tdd</command-name>"}}),
            json!({"type": "user", "uuid": "q2", "timestamp": at, "message": {"content": "<command-name>/compact</command-name>"}}),
            json!({"type": "api-request", "shapeHash": "S1", "tail": ["B1", "B2"]}),
            assistant("m1", at, [0, 1000, 1000, 0, 10, 0], uses),
            json!({"type": "api-request-shape", "shapeHash": "S9", "shape": {"system": [{"type": "text", "text": "SECRET_LATER"}], "tools": []}}),
            json!({"type": "api-request", "shapeHash": "S9", "tail": []}),
            assistant(
                "m2",
                "2099-01-01T00:01:00Z",
                [10, 100, 0, 1000, 5, 0],
                json!([{"type": "tool_use", "id": "u5", "name": "Agent", "input": {}}]),
            ),
        ],
    );
    write(
        &projects.join("main/subagents/agent-a.jsonl"),
        &[
            json!({"type": "api-request-shape", "shapeHash": "S2", "shape": {"system": [{"type": "text", "text": "SECRET_SUB"}], "tools": []}}),
            json!({"type": "api-request", "shapeHash": "S2", "tail": ["missing"]}),
            assistant("m3", at, [0, 500, 0, 0, 1, 0], json!([])),
        ],
    );
    write(
        &projects.join("bare.jsonl"),
        &[assistant("m4", at, [0, 300, 0, 0, 0, 0], json!([]))],
    );
    let group = |name: &str, tools: &[&str]| {
        json!({"type": "namespace", "name": name, "description": "SECRET_GROUP_DESC",
               "tools": tools.iter().map(|t| json!({"name": t, "description": "SECRET"})).collect::<Vec<_>>()})
    };
    let groups = [
        group("functions", &["exec"]),
        group("collaboration", &["spawn_agent"]),
        group("mcp__node_repl", &["js", "js_reset"]),
    ];
    let message = |role: &str, texts: &[&str]| {
        json!({"type": "response_item", "timestamp": at, "payload": {"type": "message", "role": role,
               "content": texts.iter().map(|t| json!({"type": "input_text", "text": t})).collect::<Vec<_>>()}})
    };
    let call = |name: &str, namespace: Option<&str>, id: &str| {
        json!({"type": "response_item", "timestamp": at, "payload": {"type": "function_call", "name": name,
               "namespace": namespace, "call_id": id, "arguments": "SECRET_ARGS"}})
    };
    let usage = |id: &str, input: u64, cached: u64| {
        json!({"type": "token_usage_record", "timestamp": at, "payload": {"response_id": id,
            "usage": {"input_tokens": input, "cached_input_tokens": cached, "cache_write_input_tokens": 0, "output_tokens": 5}}})
    };
    write(
        &root.join(".codex/sessions/2099/01/01/rollout.jsonl"),
        &[
            json!({"type": "session_meta", "timestamp": at, "payload": {"source": "exec", "base_instructions": {"text": BASE}}}),
            json!({"type": "response_item", "timestamp": at, "payload": {"type": "additional_tools", "role": "developer", "tools": groups}}),
            message("developer", &[BASE, CSKILLS, CTOOLS, ROLE, DEV]),
            message("user", &[AGENTS_MD, ENV]),
            message("user", &[PROMPT]),
            json!({"type": "response_item", "timestamp": at, "payload": {"type": "custom_tool_call", "name": "exec", "call_id": "c1", "input": "SECRET_SCRIPT"}}),
            call("spawn_agent", Some("collaboration"), "c2"),
            usage("r1", 1000, 0),
            message(
                "developer",
                &["<skills_instructions>\n- late:skill: SECRET"],
            ),
            message(
                "user",
                &["<skill>\n<name>pstack:tdd</name>\n<path>/secret</path>"],
            ),
            call("js", Some("mcp__node_repl"), "c3"),
            usage("r2", 1200, 1000),
        ],
    );

    let report: Value = serde_json::from_str(&audit(&root, None, &["--json"])).unwrap();
    let claude = &report["providers"][0];
    assert_eq!(claude["input_composition"][0]["tokens"], 2800);
    let composition = &claude["prefix_composition"];
    assert_eq!(composition["sessions"], 3);
    assert_eq!(composition["unattributed_sessions"], 1);
    let bash_def = n(&json!({"name": "Bash", "description": "SECRET_TOOL_DESC", "input_schema": {"type": "object"}}).to_string());
    let mcp_defs =
        n(
            &json!({"name": "mcp__srv__do", "description": "SECRET_MCP_DESC", "input_schema": {}})
                .to_string(),
        ) + n(&json!({"name": "mcp__srv__added", "description": "SECRET_ADDED_DESC"}).to_string());
    let main = [
        ("system", n(SYS)),
        ("builtin_tools", bash_def),
        ("mcp_tools", mcp_defs),
        ("deferred_tools", n(DEFERRED)),
        ("skills", n(SKILLS)),
        ("agents", n(AGENTS)),
        ("session_start_hooks", n(HOOK)),
        (
            "instruction_files",
            n(&format!("{CHUNK0}\nContents of {CHUNK1}")),
        ),
        ("memory", n(MEMORY) + n(MEMORY_FILE)),
        ("first_user_message", n(PROMPT)),
    ];
    let total = main.iter().map(|p| p.1).sum::<u64>() as f64;
    let mut expected = spread(2000, &main);
    expected.extend([("system", 500), ("unattributed", 300)]);
    let skills_cost = 2100.0 * n(SKILLS) as f64 / total;
    let system_cost = 2100.0 * n(SYS) as f64 / total + 625.0;
    check_components(
        composition,
        &expected,
        2800,
        &[
            ("skills", skills_cost),
            ("system", system_cost),
            ("unattributed", 375.0),
        ],
        3315.0,
    );
    let lists = &composition["listed_vs_used"];
    assert_eq!(
        listed(&lists["mcp_servers"]),
        rows4(&[("srv", 1, 2, 1), ("idle", 1, 1, 0)])
    );
    assert_eq!(
        listed(&lists["skills"]),
        rows4(&[("pstack", 1, 1, 2), ("(none)", 1, 1, 0)])
    );
    assert_eq!(
        listed(&lists["agents"]),
        rows4(&[("(none)", 1, 1, 1), ("pstack", 1, 1, 1)])
    );
    assert_eq!(
        listed(&lists["builtin_tools"]),
        rows4(&[
            ("Bash", 1, bash_def, 1),
            ("Agent", 0, 0, 2),
            ("Skill", 0, 0, 1)
        ])
    );

    let codex = &report["providers"][1];
    assert_eq!(codex["input_composition"][0]["tokens"], 2000);
    let composition = &codex["prefix_composition"];
    assert_eq!(
        (
            &composition["sessions"],
            &composition["unattributed_sessions"]
        ),
        (&json!(1), &json!(0))
    );
    let [functions, collaboration, mcp] = groups.map(|g| n(&g.to_string()));
    let parts = [
        ("system", n(BASE)),
        ("builtin_tools", functions),
        ("multi_agent_tools", collaboration),
        ("mcp_tools", mcp),
        ("skills", n(CSKILLS)),
        ("deferred_tools", n(CTOOLS)),
        ("agents", n(ROLE)),
        ("other", n(DEV)),
        ("instruction_files", n(AGENTS_MD)),
        ("environment", n(ENV)),
        ("first_user_message", n(PROMPT)),
    ];
    let total = parts.iter().map(|p| p.1).sum::<u64>() as f64;
    check_components(
        composition,
        &spread(2000, &parts),
        2000,
        &[("multi_agent_tools", 1100.0 * collaboration as f64 / total)],
        1350.0,
    );
    let lists = &composition["listed_vs_used"];
    assert_eq!(
        listed(&lists["mcp_servers"]),
        rows4(&[("node_repl", 1, 3, 1), ("codex_apps__gmail", 1, 1, 0)])
    );
    assert_eq!(
        listed(&lists["skills"]),
        rows4(&[("pstack", 1, 1, 1), ("(none)", 1, 1, 0)])
    );
    assert_eq!(listed(&lists["agents"]), rows4(&[]));
    let mut builtin = listed(&lists["builtin_tools"]);
    builtin.sort();
    assert_eq!(
        builtin,
        rows4(&[
            ("collaboration", 1, collaboration, 1),
            ("functions", 1, functions, 1)
        ])
    );

    let text = audit(&root, None, &[]);
    assert!(text.contains("Fixed prefix composition (estimated"));
    assert!(text.contains("3 sessions, 1 without a request record (unattributed)"));
    for output in [text, report.to_string()] {
        for secret in ["SECRET", "/secret", "late", "r0", root.to_str().unwrap()] {
            assert!(!output.contains(secret), "{secret} leaked");
        }
    }
    let _ = fs::remove_dir_all(&root);
}

fn codex_lists(name: &str, files: &[&[Value]]) -> Value {
    let root = std::env::temp_dir().join(format!("tessbit-audit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (i, rows) in files.iter().enumerate() {
        write(
            &root.join(format!(".codex/sessions/2099/01/01/r{i}.jsonl")),
            rows,
        );
    }
    let report: Value = serde_json::from_str(&audit(&root, None, &["--json"])).unwrap();
    let _ = fs::remove_dir_all(&root);
    report["providers"][1]["prefix_composition"]["listed_vs_used"].clone()
}

fn exec(id: &str, input: &str) -> Value {
    json!({"type": "response_item", "timestamp": "2099-01-01T00:00:00Z", "payload": {"type": "custom_tool_call", "name": "exec", "call_id": id, "input": input}})
}

fn usage_record(id: &str) -> Value {
    json!({"type": "token_usage_record", "timestamp": "2099-01-01T00:00:00Z", "payload": {"response_id": id,
        "usage": {"input_tokens": 100, "cached_input_tokens": 0, "cache_write_input_tokens": 0, "output_tokens": 1}}})
}

fn developer(text: &str) -> Value {
    json!({"type": "response_item", "timestamp": "2099-01-01T00:00:00Z", "payload": {"type": "message", "role": "developer",
           "content": [{"type": "input_text", "text": text}]}})
}

#[test]
fn codex_mcp_call_inside_exec_counts_for_its_server() {
    let lists = codex_lists(
        "exec-mcp",
        &[&[exec(
            "c1",
            "text(await tools.mcp__node_repl__js({code:\"1\"}))",
        )]],
    );
    assert_eq!(
        listed(&lists["mcp_servers"]),
        rows4(&[("node_repl", 0, 0, 1)])
    );
    assert_eq!(
        listed(&lists["builtin_tools"]),
        rows4(&[("functions", 0, 0, 1)])
    );
}

#[test]
fn codex_skill_read_inside_exec_counts_for_its_namespace() {
    let listing = developer(
        "<skills_instructions>\n- `r0` = `/secret/skills`\n- ponytail: SECRET (file: r0/ponytail/SKILL.md)\n- pstack:poteto-mode: SECRET (file: r1/skills/poteto-mode/SKILL.md)\n- pstack:tdd: SECRET (file: r1/skills/tdd/SKILL.md)\n</skills_instructions>",
    );
    let lists = codex_lists(
        "exec-skill",
        &[&[
            listing,
            usage_record("r1"),
            exec(
                "c1",
                "cat /secret/skills/ponytail/SKILL.md ${p}/poteto-mode/SKILL.md /x/{tdd,unlisted}/SKILL.md /secret/skills/ponytail/SKILL.md",
            ),
        ]],
    );
    assert_eq!(
        listed(&lists["skills"]),
        rows4(&[("pstack", 1, 2, 2), ("(none)", 1, 1, 1)])
    );
}

#[test]
fn codex_apps_calls_split_by_listed_server_and_copied_calls_count_once() {
    let listing = developer(
        "<tools>\n- mcp__codex_apps__github: SECRET\n- mcp__codex_apps__linear: SECRET\n- mcp__headroom: SECRET\n</tools>",
    );
    let call = exec(
        "c1",
        "await tools.mcp__codex_apps__github_get_pr_info({}); await tools.mcp__codex_apps__github_fetch_issue ({}); tools.mcp__codex_apps__linear_list_issues({}); tools.mcp__headroom__headroom_retrieve({}); typeof tools.mcp__headroom__x",
    );
    let lists = codex_lists(
        "exec-apps",
        &[
            &[listing.clone(), usage_record("r1"), call.clone()],
            &[listing, usage_record("r2"), call],
        ],
    );
    assert_eq!(
        listed(&lists["mcp_servers"]),
        rows4(&[
            ("codex_apps__github", 2, 1, 2),
            ("codex_apps__linear", 2, 1, 1),
            ("headroom", 2, 1, 1),
        ])
    );
}

fn close(got: &Value, want: f64) {
    let got = got.as_f64().unwrap();
    assert!((got - want).abs() < 1e-9, "{got} != {want}");
}

fn cost(usage: &[[u64; 6]]) -> f64 {
    usage
        .iter()
        .map(|&[input, write, hour, read, output, _]| {
            input as f64
                + (write - hour) as f64 * 1.25
                + hour as f64 * 2.0
                + read as f64 * 0.1
                + output as f64 * 5.0
        })
        .sum()
}

#[test]
fn long_context_tables_match_hand_computed_values_and_leak_nothing() {
    let root = std::env::temp_dir().join(format!("tessbit-audit-long-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let projects = root.join(".claude/projects/p");
    let main: [(&str, &str, [u64; 6]); 10] = [
        ("00:00:00", "m-a", [0, 30_000, 30_000, 0, 100, 0]),
        ("00:01:00", "m-a", [0, 1_000, 1_000, 120_000, 200, 0]),
        ("00:07:00", "m-a", [0, 125_000, 0, 0, 300, 0]),
        ("00:09:00", "m-a", [0, 20_000, 20_000, 0, 50, 0]),
        ("00:10:00", "m-b", [0, 22_000, 22_000, 0, 50, 0]),
        ("00:11:00", "m-b", [0, 24_000, 24_000, 0, 50, 0]),
        ("02:12:00", "m-b", [0, 30_000, 30_000, 0, 50, 0]),
        ("04:13:00", "m-b", [0, 31_000, 31_000, 0, 50, 0]),
        ("04:20:00", "m-b", [0, 32_000, 32_000, 0, 50, 0]),
        ("04:21:00", "m-b", [0, 33_000, 33_000, 0, 50, 0]),
    ];
    let request = |hash: &str| json!({"type": "api-request", "shapeHash": hash});
    let compact = |at: &str, trigger: &str, pre: u64, post: u64| {
        json!({"type": "system", "subtype": "compact_boundary", "timestamp": format!("2099-01-01T{at}Z"),
            "content": "SECRET_COMPACT", "compactMetadata": {"trigger": trigger, "preTokens": pre, "postTokens": post}})
    };
    let mut rows = vec![request("h1")];
    for (i, &(at, model, usage)) in main.iter().enumerate() {
        let content = if i == 0 {
            json!([{"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "/secret/a"}}])
        } else {
            json!([])
        };
        let mut row = assistant(
            &format!("a{i}"),
            &format!("2099-01-01T{at}Z"),
            usage,
            content,
        );
        row["message"]["model"] = json!(model);
        rows.push(row);
        match i {
            0 => rows.push(result("t1", json!(READ_OUT))),
            2 => rows.push(compact("00:08:00", "auto", 125_300, 20_000)),
            4 => rows.push(request("h2")),
            5 => rows.push(compact("00:12:00", "manual", 24_050, 10_000)),
            _ => {}
        }
    }
    write(&projects.join("s.jsonl"), &rows);

    let mut sub: Vec<[u64; 6]> = vec![[0, 50_000, 50_000, 0, 10, 0]];
    sub.extend([[0, 0, 0, 101_000, 10, 0]; 31]);
    sub.push([0, 60_000, 0, 50_000, 10, 0]);
    let mut rows = Vec::new();
    for (i, &usage) in sub.iter().enumerate() {
        let content = if i == 0 {
            json!([{"type": "tool_use", "id": "u1", "name": "Read", "input": {}}])
        } else {
            json!([])
        };
        let at = format!("2099-01-02T00:{:02}:{:02}Z", i / 60, i % 60);
        rows.push(assistant(&format!("b{i}"), &at, usage, content));
        if i == 0 {
            rows.push(result("u1", json!(BASH_OUT)));
        }
    }
    write(&projects.join("s/subagents/agent-a.jsonl"), &rows);

    let usage = |id: &str, at: &str, input: u64, cached: u64| {
        json!({"type": "token_usage_record", "timestamp": at, "payload": {"response_id": id,
            "usage": {"input_tokens": input, "cached_input_tokens": cached, "cache_write_input_tokens": 0, "output_tokens": 10}}})
    };
    write(
        &root.join(".codex/sessions/2099/01/01/rollout.jsonl"),
        &[
            json!({"type": "session_meta", "payload": {"source": "exec"}}),
            usage("x1", "2099-01-01T00:00:00Z", 100_000, 0),
            usage("x2", "2099-01-01T00:00:10Z", 160_000, 100_000),
            usage("x3", "2099-01-01T00:00:20Z", 170_000, 160_000),
            json!({"type": "compacted", "timestamp": "2099-01-01T00:00:25Z", "payload": {"message": "SECRET_SUMMARY",
                "latest_token_usage_record": {"usage": {"input_tokens": 170_000}}}}),
            usage("x4", "2099-01-01T00:00:30Z", 60_000, 0),
        ],
    );

    let report: Value = serde_json::from_str(&audit(&root, None, &["--json"])).unwrap();
    let claude = &report["providers"][0];
    let input = 468_000.0 + 3_291_000.0;
    assert_eq!(claude["input_tokens"], 3_759_000);
    let all = main
        .iter()
        .map(|m| m.2)
        .chain(sub.iter().copied())
        .collect::<Vec<_>>();
    let total = cost(&all);

    let sessions = claude["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 8);
    for (row, (kind, calls, n, tokens, beyond)) in sessions.iter().zip([
        ("main", "1-20", 1, 468_000.0, 46_000.0),
        ("main", "21-100", 0, 0.0, 0.0),
        ("main", "101-300", 0, 0.0, 0.0),
        ("main", "over_300", 0, 0.0, 0.0),
        ("subagent", "1-20", 0, 0.0, 0.0),
        ("subagent", "21-100", 1, 3_291_000.0, 41_000.0),
        ("subagent", "101-300", 0, 0.0, 0.0),
        ("subagent", "over_300", 0, 0.0, 0.0),
    ]) {
        assert_eq!(
            (row["kind"].as_str(), row["calls"].as_str()),
            (Some(kind), Some(calls))
        );
        assert_eq!(row["sessions"], n);
        close(&row["input_percent"], 100.0 * tokens / input);
        close(&row["beyond_100k_percent"], 100.0 * beyond / input);
    }

    let long = &claude["long_context"];
    assert_eq!(
        long["compactions"],
        json!({"auto": 1, "manual": 1, "unknown": 0, "pre_tokens_median": 125_300, "post_tokens_median": 20_000})
    );
    let (read, bash) = (n(READ_OUT), n(BASH_OUT));
    let over = &long["over_100k"];
    assert_eq!(
        (over["calls"].as_u64(), over["context_tokens"].as_u64()),
        (Some(34), Some(3_487_000))
    );
    let parts = [
        ("fixed_prefix", 1_660_000),
        ("prior_output", 5_680),
        ("tool_results", 32 * bash + 2 * read),
        ("tool_results_10_calls_old", 22 * bash),
        ("tool_results_30_calls_old", 2 * bash),
        ("main_exploratory_results", 2 * read),
        (
            "other",
            3_487_000 - 1_660_000 - 5_680 - 32 * bash - 2 * read,
        ),
    ];
    let rows = over["estimated_composition"].as_array().unwrap();
    assert_eq!(rows.len(), parts.len());
    for (row, (name, tokens)) in rows.iter().zip(parts) {
        assert_eq!(
            (row["name"].as_str(), row["tokens"].as_u64()),
            (Some(name), Some(tokens))
        );
        close(&row["percent"], 100.0 * tokens as f64 / 3_487_000.0);
    }
    for (row, threshold) in long["estimated_compaction_upper_bound"]
        .as_array()
        .unwrap()
        .iter()
        .zip([150_000, 200_000, 250_000])
    {
        assert_eq!(
            row,
            &json!({"threshold": threshold, "compactions": 0, "input_percent": 0.0, "cost_percent": 0.0})
        );
    }

    let rewrites = claude["cache_rewrites"].as_array().unwrap();
    assert_eq!(rewrites.len(), 14);
    let expected = [
        ("main", "after_compact", 2, 50_000, 100_000.0),
        ("main", "idle_over_1h", 1, 31_000, 62_000.0),
        ("main", "model_changed", 1, 22_000, 44_000.0),
        ("main", "definitions_changed", 1, 24_000, 48_000.0),
        ("main", "idle_over_5m_with_5m_ttl", 1, 125_000, 156_250.0),
        ("main", "idle_5m_to_1h_with_1h_ttl", 1, 32_000, 64_000.0),
        ("main", "no_visible_cause", 1, 33_000, 66_000.0),
        ("subagent", "no_visible_cause", 1, 60_000, 75_000.0),
    ];
    for row in rewrites {
        let key = (
            row["kind"].as_str().unwrap(),
            row["cause"].as_str().unwrap(),
        );
        let (calls, tokens, weighted) = expected
            .iter()
            .find(|e| (e.0, e.1) == key)
            .map_or((0, 0, 0.0), |e| (e.2, e.3, e.4));
        assert_eq!(
            (row["calls"].as_u64(), row["tokens"].as_u64()),
            (Some(calls), Some(tokens)),
            "{key:?}"
        );
        close(&row["cost_percent"], 100.0 * weighted / total);
    }

    let codex = &report["providers"][1];
    assert_eq!(codex["input_tokens"], 490_000);
    let long = &codex["long_context"];
    assert_eq!(
        long["compactions"],
        json!({"auto": 0, "manual": 0, "unknown": 1, "pre_tokens_median": 170_000, "post_tokens_median": 60_000})
    );
    close(
        &codex["sessions"][0]["beyond_100k_percent"],
        100.0 * 130_000.0 / 490_000.0,
    );
    assert_eq!(
        long["over_100k"]["estimated_composition"][6]["tokens"],
        129_970
    );
    let hypothetical = long["estimated_compaction_upper_bound"].as_array().unwrap();
    assert_eq!(hypothetical[0]["compactions"], 1);
    close(
        &hypothetical[0]["input_percent"],
        100.0 * 200_000.0 / 490_000.0,
    );
    let compaction = 160_000.0 * 0.1 + 5_000.0 * 5.0 + 60_000.0;
    let codex_cost = 230_000.0 + 260_000.0 * 0.1 + 40.0 * 5.0;
    close(
        &hypothetical[0]["cost_percent"],
        100.0 * (200_000.0 * 0.1 - compaction) / codex_cost,
    );
    for row in &hypothetical[1..] {
        assert_eq!(row["compactions"], 0);
        close(&row["cost_percent"], 0.0);
    }

    let text = audit(&root, None, &[]);
    assert!(text.contains("Sessions by call count"));
    assert!(text.contains("Compactions: 1 auto, 1 manual"));
    assert!(text.contains("Context of calls over 100k (estimated"));
    assert!(text.contains("Earlier compaction (estimated upper bound"));
    assert!(text.contains("idle_over_5m_with_5m_ttl"));
    for output in [text, report.to_string()] {
        for secret in ["SECRET", "/secret", root.to_str().unwrap()] {
            assert!(!output.contains(secret), "{secret} leaked");
        }
    }
    let _ = fs::remove_dir_all(&root);
}
