use super::*;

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
