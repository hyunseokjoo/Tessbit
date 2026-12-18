use futures_executor::block_on;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx_core::{connection::ConnectOptions, query::query};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};
use tessbit::Workspace;

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-stats-json-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("work")).unwrap();
        Self(root)
    }

    fn workspace(&self) -> Workspace {
        Workspace::new(&self.0.join("work"), &self.0).unwrap()
    }

    async fn db(&self) -> SqliteConnection {
        SqliteConnectOptions::new()
            .filename(self.0.join(".tessbit/tessbit.db"))
            .foreign_keys(true)
            .connect()
            .await
            .unwrap()
    }

    fn stats(&self, daily: bool) -> Vec<u8> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
        command.args(["stats", "--json"]);
        if daily {
            command.arg("--daily");
        }
        let output = command
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .current_dir(self.0.join("work"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(output.stderr.is_empty(), "{:?}", output.stderr);
        assert_eq!(output.stdout.last(), Some(&b'\n'));
        output.stdout
    }

    async fn check_projection(&self, daily: bool) -> Value {
        let bytes = self.stats(daily);
        assert_eq!(bytes, self.stats(daily), "group order must be stable");
        let mut actual: Value = serde_json::from_slice(&bytes).unwrap();
        let tokens = actual
            .as_object_mut()
            .unwrap()
            .remove("token_measurements")
            .unwrap();
        let report: Value = serde_json::from_slice(
            &serde_json::to_vec(&self.workspace().stats(daily).await.unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(actual, report, "every pre-existing field must be preserved");
        assert_eq!(tokens["schema_version"], 1);
        assert_eq!(tokens["total"], report["total"]["tokens"]);
        assert_eq!(tokens["groups"], report["measurements"]);
        let filters: Vec<Value> = report["filters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|filter| {
                let mut tokens = filter["tokens"].clone();
                tokens["day"] = filter["day"].clone();
                tokens["mode"] = filter["mode"].clone();
                tokens
            })
            .collect();
        assert_eq!(tokens["filters"], json!(filters));
        assert_eq!(actual["schema_version"], 1);
        assert_eq!(actual["daily"], daily);
        tokens
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn call(
    conn: &mut SqliteConnection,
    ws: &Workspace,
    at: i64,
    mode: &str,
    measurement: Option<(&str, &str, i64, i64)>,
) {
    let id = query(
        "INSERT INTO filter_event(scope_id, occurred_at, mode, input_bytes, output_bytes)
         VALUES (?, ?, ?, 10, 5)",
    )
    .bind(ws.scope_id())
    .bind(at)
    .bind(mode)
    .execute(&mut *conn)
    .await
    .unwrap()
    .last_insert_rowid();
    if let Some((tokenizer, version, input, output)) = measurement {
        query(
            "INSERT INTO token_measurement(scope_id, call_id, tokenizer, tokenizer_version,
                                           input_tokens, output_tokens)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(ws.scope_id())
        .bind(id)
        .bind(tokenizer)
        .bind(version)
        .bind(input)
        .bind(output)
        .execute(conn)
        .await
        .unwrap();
    }
}

fn summary(measured: u64, unmeasured: u64, totals: Option<(u128, u128, i128, f64)>) -> Value {
    json!({
        "measured_calls": measured, "unmeasured_calls": unmeasured,
        "input_tokens": totals.map(|t| t.0), "output_tokens": totals.map(|t| t.1),
        "saved_tokens": totals.map(|t| t.2), "savings_percent": totals.map(|t| t.3)
    })
}

#[test]
fn stats_json_projects_report_and_keeps_legacy_fields_and_group_order() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace();
        ws.init().await.unwrap();
        let mut conn = p.db().await;
        // Insert out of order so the assertion does not rely on insertion order.
        for (at, mode, tokenizer, version, input, output) in [
            (86400, "logs", "tok:a", "v2", 10, 20),
            (86400, "logs", "tok:a", "v1", 900, 900),
            (86399, "logs", "tok:a", "v1", 100, 50),
            (86400, "logs", "tok", "a:v1", 0, 0),
            (86400, "json", "tok:a", "v1", 0, 7),
            (86399, "json", "tok:a", "v1", 0, 0),
        ] {
            call(
                &mut conn,
                &ws,
                at,
                mode,
                Some((tokenizer, version, input, output)),
            )
            .await;
        }
        call(&mut conn, &ws, 86399, "pass", None).await;
        call(&mut conn, &ws, 86400, "pass", None).await;
        query(
            "INSERT INTO token_measurement(scope_id, call_id, tokenizer, tokenizer_version, unmeasured)
             SELECT scope_id, max(id), 'tok:a', 'v1', 'tokenizer_unavailable' FROM filter_event",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        for (id, at, cached) in [("first", 86399, Some(30)), ("second", 86400, None)] {
            ws.import(&serde_json::from_value(json!({
                "id": id, "created_at": at, "provider": "provider", "model": "model",
                "usage": {"input_tokens": 100, "input_tokens_details": {"cached_tokens": cached},
                          "output_tokens": 20}
            })).unwrap()).await.unwrap();
        }
        for daily in [false, true] {
            let tokens = p.check_projection(daily).await;
            assert_eq!(
                tokens["total"],
                summary(6, 2, Some((1010, 977, 33, 100.0 * 33.0 / 1010.0)))
            );
            let groups = tokens["groups"].as_array().unwrap();
            let identities: Vec<Value> = groups
                .iter()
                .map(|g| {
                    json!([
                        g["day"],
                        g["mode"],
                        g["tokenizer"],
                        g["tokenizer_version"],
                        g["input_tokens"]
                    ])
                })
                .collect();
            let expected = if daily {
                json!([
                    ["1970-01-01", "json", "tok:a", "v1", 0],
                    ["1970-01-01", "logs", "tok:a", "v1", 100],
                    ["1970-01-02", "json", "tok:a", "v1", 0],
                    ["1970-01-02", "logs", "tok", "a:v1", 0],
                    ["1970-01-02", "logs", "tok:a", "v1", 900],
                    ["1970-01-02", "logs", "tok:a", "v2", 10]
                ])
            } else {
                json!([
                    [null, "json", "tok:a", "v1", 0],
                    [null, "logs", "tok", "a:v1", 0],
                    [null, "logs", "tok:a", "v1", 1000],
                    [null, "logs", "tok:a", "v2", 10]
                ])
            };
            assert_eq!(json!(identities), expected);
            let negative = groups.last().unwrap();
            assert_eq!(negative["output_tokens"], 20);
            assert_eq!(negative["saved_tokens"], -10);
            assert_eq!(negative["savings_percent"], -100.0);
            assert!(groups.iter().all(|g| g["unmeasured_calls"] == 0));
            let legacy: Value = serde_json::from_slice(&p.stats(daily)).unwrap();
            assert_eq!(legacy["total"]["calls"], 8);
            assert_eq!(legacy["total"]["input_bytes"], 80);
            assert_eq!(legacy["total"]["output_bytes"], 40);
            assert_eq!(legacy["total"]["saved_bytes"], 40);
            assert_eq!(legacy["total"]["savings_percent"], 50.0);
            let usage = legacy["usage"].as_array().unwrap();
            assert_eq!(usage.len(), if daily { 2 } else { 1 });
            assert_eq!(usage[0]["input_tokens"], if daily { 100 } else { 200 });
            assert_eq!(usage[0]["output_tokens"], if daily { 20 } else { 40 });
            if daily {
                assert_eq!(usage[0]["cached_tokens"], 30);
                assert_eq!(usage[0]["uncached_tokens"], 70);
                assert!(usage[1]["cached_tokens"].is_null());
            } else {
                assert!(usage[0]["cached_tokens"].is_null());
                assert!(usage[0]["uncached_tokens"].is_null());
                assert_eq!(groups[0]["output_tokens"], 7);
                assert_eq!(groups[0]["saved_tokens"], -7);
                assert_eq!(groups[0]["savings_percent"], 0.0);
                assert_eq!(groups[2]["saved_tokens"], 50);
                assert_eq!(groups[2]["savings_percent"], 5.0);
            }
        }
    });
}

#[test]
fn stats_json_distinguishes_empty_unmeasured_and_measured_zero() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace();
        for initialized in [false, true] {
            if initialized {
                ws.init().await.unwrap();
            }
            for daily in [false, true] {
                let tokens = p.check_projection(daily).await;
                assert_eq!(tokens["total"], summary(0, 0, None));
                assert_eq!(tokens["filters"], json!([]));
                assert_eq!(tokens["groups"], json!([]));
            }
            assert_eq!(p.0.join(".tessbit").exists(), initialized);
        }
        let mut conn = p.db().await;
        call(&mut conn, &ws, 0, "pass", None).await;
        for daily in [false, true] {
            let tokens = p.check_projection(daily).await;
            assert_eq!(tokens["total"], summary(0, 1, None));
            assert!(tokens["filters"][0]["input_tokens"].is_null());
            assert_eq!(tokens["groups"], json!([]));
        }
        call(&mut conn, &ws, 0, "json", Some(("tok", "v1", 0, 0))).await;
        for daily in [false, true] {
            let tokens = p.check_projection(daily).await;
            assert_eq!(tokens["total"], summary(1, 1, Some((0, 0, 0, 0.0))));
            assert_eq!(tokens["filters"][0]["input_tokens"], 0);
            assert_eq!(tokens["filters"][1]["unmeasured_calls"], 1);
            assert!(tokens["filters"][1]["input_tokens"].is_null());
            assert_eq!(tokens["groups"][0]["input_tokens"], 0);
        }
    });
}

#[derive(Deserialize)]
struct ExactTokens {
    input_tokens: u128,
    output_tokens: u128,
    saved_tokens: i128,
}

#[derive(Deserialize)]
struct ExactMeasurements {
    total: ExactTokens,
    filters: Vec<ExactTokens>,
    groups: Vec<ExactTokens>,
}

#[derive(Deserialize)]
struct ExactJson {
    token_measurements: ExactMeasurements,
}

#[test]
fn stats_json_preserves_token_integers_beyond_u64_and_negative_savings() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace();
        ws.init().await.unwrap();
        let mut conn = p.db().await;
        for _ in 0..3 {
            call(&mut conn, &ws, 0, "logs", Some(("tok", "v1", i64::MAX, 0))).await;
            call(&mut conn, &ws, 0, "json", Some(("tok", "v1", 0, i64::MAX))).await;
        }
        let large = 3 * i64::MAX as u128;
        for daily in [false, true] {
            let bytes = p.stats(daily);
            assert_eq!(bytes, p.stats(daily));
            let actual: ExactJson = serde_json::from_slice(&bytes).unwrap();
            let tokens = actual.token_measurements;
            assert_eq!(tokens.total.input_tokens, large);
            assert_eq!(tokens.total.output_tokens, large);
            assert_eq!(tokens.total.saved_tokens, 0);
            for rows in [&tokens.filters, &tokens.groups] {
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0].input_tokens, 0);
                assert_eq!(rows[0].output_tokens, large);
                assert_eq!(rows[0].saved_tokens, -(large as i128));
                assert_eq!(rows[1].input_tokens, large);
                assert_eq!(rows[1].output_tokens, 0);
                assert_eq!(rows[1].saved_tokens, large as i128);
            }
        }
    });
}
