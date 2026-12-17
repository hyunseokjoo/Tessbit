use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let home = std::env::temp_dir().join(format!(
            "tb-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&home).unwrap();
        for name in ["a/sub", "b"] {
            fs::create_dir_all(home.join(name)).unwrap();
        }
        for name in ["a", "b"] {
            let out = Command::new("git")
                .args(["init", "--quiet"])
                .env_clear()
                .env("HOME", &home)
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .current_dir(home.join(name))
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        Self(home)
    }
    fn call(&self, dir: &str, args: &[&str], data: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(self.0.join(dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(data.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
    fn ok(&self, dir: &str, args: &[&str], data: &str) -> String {
        let out = self.call(dir, args, data);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn init_is_scoped_and_repeatable() {
    let p = Project::new();
    assert!(p.ok("a", &["status"], "").contains("Initialized: false"));
    assert!(!p.0.join(".tessbit").exists());
    let init = p.ok("a", &["init"], "");
    assert_eq!(init, p.ok("a/sub", &["init"], ""));
    let status = p.ok("a", &["status"], "");
    assert_eq!(status, p.ok("a/sub", &["status"], ""));
    assert!(status.contains("Initialized: true"));
    assert!(!status.contains(p.0.to_str().unwrap()));
    assert!(p.ok("b", &["status"], "").contains("Initialized: false"));
    assert_ne!(init, p.ok("b", &["init"], ""));
}
#[test]
fn init_reports_an_unwritable_store() {
    let p = Project::new();
    fs::write(p.0.join(".tessbit"), "occupied").unwrap();
    let failure = p.call("a", &["init"], "");
    assert!(!failure.status.success());
    assert!(!failure.stderr.is_empty());
}

impl Project {
    fn stats(&self, dir: &str) -> serde_json::Value {
        serde_json::from_str(&self.ok(dir, &["stats", "--json"], "")).unwrap()
    }
}

#[test]
fn counts_utf8_bytes_only_for_registered_worktrees() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    assert_eq!(p.stats("a")["total"]["savings_percent"], 0.0);
    let args = ["filter", "--mode", "logs"];
    let line = "연결 재시도\n";
    let input = line.repeat(5);
    let output = p.ok("a/sub", &args, &input);
    assert_eq!(output, "연결 재시도 ×5\n");
    p.ok("a", &args, "끝");
    p.ok("a", &["init"], "");
    let report = p.stats("a");
    let row = &report["total"];
    assert_eq!(
        report
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "daily",
            "filters",
            "schema_version",
            "scope_id",
            "total",
            "usage"
        ]
    );
    assert_eq!(
        row.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "calls",
            "day",
            "input_bytes",
            "mode",
            "output_bytes",
            "saved_bytes",
            "savings_percent"
        ]
    );
    let input_bytes = input.len() + "끝".len();
    let saved = input.len() - output.len();
    assert_eq!(row["calls"], 2);
    assert_eq!(row["input_bytes"], input_bytes);
    assert_eq!(row["output_bytes"], input_bytes - saved);
    assert_eq!(row["saved_bytes"], saved);
    assert!(
        (row["savings_percent"].as_f64().unwrap() - 100.0 * saved as f64 / input_bytes as f64)
            .abs()
            < 1e-10
    );
    assert_eq!(report["filters"][0]["mode"], "logs");
    p.ok("b", &args, &input);
    p.ok("b", &["init"], "");
    assert_eq!(p.stats("b")["total"]["calls"], 0);
    assert_eq!(report, p.stats("a/sub"));
    let daily: serde_json::Value =
        serde_json::from_str(&p.ok("a", &["stats", "--json", "--daily"], "")).unwrap();
    assert_eq!(daily["filters"][0]["day"].as_str().unwrap().len(), 10);
    assert_eq!(daily["total"], *row);
    assert_eq!(
        p.call("a", &["stats", "--json", "--json"], "")
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn corrupt_database_does_not_change_stdout() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    fs::write(p.0.join(".tessbit/tessbit.db"), "corrupt").unwrap();
    let out = p.call("a", &["filter", "--mode", "json"], "[ 42 ]");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"[42]");
    assert!(!out.stderr.is_empty());
}

#[test]
fn import_is_idempotent_scoped_and_excludes_content() {
    let p = Project::new();
    let args = ["usage", "import"];
    let response = r#"{"id":"r1","model":"m","provider":"provider-a","created_at":86400,"input":"private-prompt","output":"private-answer","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":60},"output_tokens":20}}"#;
    assert!(!p.call("a", &args, response).status.success());
    p.ok("a", &["init"], "");
    assert_eq!(p.ok("a", &args, response), "Imported\n");
    assert_eq!(p.ok("a/sub", &args, response), "Already imported\n");
    let report = p.stats("a");
    assert_eq!(report["total"]["calls"], 0);
    assert_eq!(
        report["usage"],
        serde_json::json!([{
            "day":null,"provider":"provider-a","model":"m","responses":1,
            "input_tokens":100,"cached_tokens":60,"uncached_tokens":40,"output_tokens":20
        }])
    );
    let second = r#"{"id":"r2","model":"m","provider":"provider-a","created_at":0,"usage":{"input_tokens":50}}"#;
    p.ok("a", &args, second);
    let aggregate = p.stats("a");
    let tokens = &aggregate["usage"][0];
    assert_eq!(tokens["input_tokens"], 150);
    for field in ["cached_tokens", "uncached_tokens", "output_tokens"] {
        assert!(tokens.get(field).unwrap().is_null());
    }
    p.ok(
        "a",
        &args,
        &second.replace("r2", "r3").replace("\"m\"", "\"m2\""),
    );
    let daily: serde_json::Value =
        serde_json::from_str(&p.ok("a", &["stats", "--daily", "--json"], "")).unwrap();
    let rows = daily["usage"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["day"], "1970-01-01");
    assert_eq!(rows[1]["model"], "m2");
    assert_eq!(rows[2]["day"], "1970-01-02");
    p.ok("b", &["init"], "");
    assert_eq!(p.ok("b", &args, response), "Imported\n");
    let db = fs::read(p.0.join(".tessbit/tessbit.db")).unwrap();
    assert!(!String::from_utf8_lossy(&db).contains("private-"));
}

#[test]
fn invalid_usage_is_rejected_without_writing() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    for usage in [
        r#"{"input_tokens":1,"input_tokens_details":{"cached_tokens":2}}"#,
        r#"{"input_tokens":-1}"#,
        r#"{"output_tokens":"3"}"#,
        "{}",
    ] {
        let data = format!(r#"{{"id":"r","usage":{usage}}}"#);
        let out = p.call("a", &["usage", "import"], &data);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    assert_eq!(p.stats("a")["usage"], serde_json::json!([]));
}
