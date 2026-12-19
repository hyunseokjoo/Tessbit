use super::*;

async fn storage_counts(conn: &mut SqliteConnection) -> (i64, i64) {
    let calls = query_scalar("SELECT count(*) FROM filter_event")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let measurements = query_scalar("SELECT count(*) FROM token_measurement")
        .fetch_one(conn)
        .await
        .unwrap();
    (calls, measurements)
}

async fn assert_latest_unmeasured(
    conn: &mut SqliteConnection,
    input_bytes: usize,
    output_bytes: usize,
    reason: &str,
) {
    let row = query(
        "SELECT f.input_bytes, f.output_bytes, m.* FROM filter_event f
         JOIN token_measurement m ON m.scope_id = f.scope_id AND m.call_id = f.id
         ORDER BY f.id DESC LIMIT 1",
    )
    .fetch_one(conn)
    .await
    .unwrap();
    assert_eq!(row.get::<i64, _>("input_bytes"), input_bytes as i64);
    assert_eq!(row.get::<i64, _>("output_bytes"), output_bytes as i64);
    assert_eq!(row.get::<String, _>("unmeasured"), reason);
    for column in ["tokenizer", "tokenizer_version"] {
        assert!(row.get::<Option<String>, _>(column).is_none());
    }
    for column in ["input_tokens", "output_tokens"] {
        assert!(row.get::<Option<i64>, _>(column).is_none());
    }
}

#[test]
fn anonymous_counter_results_are_not_attributed_to_the_builtin_tokenizer() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    let ws = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    let input = b"hello world";
    let mut output = Vec::new();
    let filtered =
        tessbit::filter_with_counter(tessbit::Mode::Logs, &input[..], &mut output, |text| {
            Ok(text.len() as u64)
        })
        .unwrap();
    assert_eq!(filtered.tokens.as_ref().unwrap().input_tokens, 11);
    assert_eq!(output, input);
    block_on(async {
        ws.record(tessbit::Mode::Logs, filtered).await.unwrap();
        let mut conn = p.db().await;
        assert_eq!(storage_counts(&mut conn).await, (1, 1));
        assert_latest_unmeasured(&mut conn, input.len(), output.len(), "custom_counter").await;
        conn.close().await.unwrap();
    });
}

#[test]
fn logs_and_json_store_one_measurement_per_call_without_content_or_arguments() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    let scope = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    block_on(async {
        let mut conn = p.db().await;
        for (mode, input, expected) in [
            (
                "logs",
                "private-log-line\nprivate-log-line\n",
                "private-log-line ×2\n",
            ),
            (
                "json",
                "{ \"private-key\": \"private-value\" }",
                "{\"private-key\":\"private-value\"}",
            ),
        ] {
            let out = p.call("a/sub", &["filter", "--mode", mode], input);
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, expected.as_bytes());
            assert!(out.stderr.is_empty(), "{out:?}");
            let row = query(
                "SELECT f.id, f.scope_id, f.input_bytes, f.output_bytes, m.*
                 FROM filter_event f JOIN token_measurement m
                 ON m.scope_id = f.scope_id AND m.call_id = f.id WHERE f.mode = ?",
            )
            .bind(mode)
            .fetch_one(&mut conn)
            .await
            .unwrap();
            assert_eq!(row.get::<i64, _>("id"), row.get::<i64, _>("call_id"));
            assert_eq!(row.get::<String, _>("scope_id"), scope.scope_id());
            assert_eq!(row.get::<i64, _>("input_bytes"), input.len() as i64);
            assert_eq!(row.get::<i64, _>("output_bytes"), expected.len() as i64);
            assert_eq!(row.get::<String, _>("tokenizer"), tessbit::TOKENIZER);
            assert_eq!(
                row.get::<String, _>("tokenizer_version"),
                tessbit::TOKENIZER_VERSION
            );
            assert_eq!(
                row.get::<i64, _>("input_tokens"),
                tessbit::count_tokens(input).unwrap() as i64
            );
            assert_eq!(
                row.get::<i64, _>("output_tokens"),
                tessbit::count_tokens(expected).unwrap() as i64
            );
            assert!(row.get::<Option<String>, _>("unmeasured").is_none());
        }
        assert_eq!(storage_counts(&mut conn).await, (2, 2));
        conn.close().await.unwrap();
    });
    let db = fs::read(p.0.join(".tessbit/tessbit.db")).unwrap();
    let text = String::from_utf8_lossy(&db);
    for secret in ["private-", "--mode", "filter --mode"] {
        assert!(!text.contains(secret), "stored {secret}");
    }
    assert_eq!(p.stats("a")["usage"], serde_json::json!([]));
}

#[test]
fn failed_call_measurement_and_commit_writes_roll_back_without_changing_stdout() {
    for setup in [
        "CREATE TRIGGER fail_write BEFORE INSERT ON token_measurement BEGIN SELECT RAISE(IGNORE); END",
        "CREATE TRIGGER fail_write BEFORE INSERT ON filter_event BEGIN SELECT RAISE(IGNORE); END",
        "CREATE TRIGGER fail_write BEFORE INSERT ON filter_event BEGIN SELECT RAISE(FAIL, 'injected write failure'); END",
        "CREATE TRIGGER fail_write BEFORE INSERT ON token_measurement BEGIN SELECT RAISE(FAIL, 'injected write failure'); END",
        "CREATE TRIGGER fail_write AFTER INSERT ON token_measurement BEGIN SELECT RAISE(FAIL, 'injected write failure'); END",
        "CREATE TABLE commit_failure(scope_id TEXT REFERENCES scope(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER fail_write AFTER INSERT ON token_measurement BEGIN INSERT INTO commit_failure VALUES ('missing'); END",
    ] {
        let p = Project::new();
        p.ok("a", &["init"], "");
        block_on(async {
            let mut conn = p.db().await;
            raw_sql(setup).execute(&mut conn).await.unwrap();
            for (mode, input, expected) in [
                ("logs", "private line\nprivate line\n", "private line ×2\n"),
                ("json", "[ 1, 2 ]", "[1,2]"),
            ] {
                let out = p.call("a", &["filter", "--mode", mode], input);
                assert!(out.status.success(), "{out:?}");
                assert_eq!(out.stdout, expected.as_bytes());
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("statistics unavailable"),
                    "{out:?}"
                );
                assert_eq!(storage_counts(&mut conn).await, (0, 0), "{setup}");
            }
            query("DROP TRIGGER fail_write")
                .execute(&mut conn)
                .await
                .unwrap();
            p.ok("a", &["filter", "--mode", "json"], "[ 42 ]");
            assert_eq!(storage_counts(&mut conn).await, (1, 1));
            conn.close().await.unwrap();
        });
    }
}

#[test]
fn filters_without_initialization_do_not_create_or_append_to_database() {
    let p = Project::new();
    for mode in ["pass", "logs", "json"] {
        let out = p.call("a", &["filter", "--mode", mode], "[ 42 ]");
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        assert!(!p.0.join(".tessbit").exists());
    }
    p.ok("b", &["init"], "");
    for mode in ["pass", "logs", "json"] {
        p.ok("a", &["filter", "--mode", mode], "[ 42 ]");
    }
    block_on(async {
        let mut conn = p.db().await;
        assert_eq!(storage_counts(&mut conn).await, (0, 0));
        conn.close().await.unwrap();
    });
}

#[test]
fn counter_failures_store_bytes_and_safe_unmeasured_reasons() {
    use tessbit::{Mode, Unmeasured};
    let p = Project::new();
    p.ok("a", &["init"], "");
    let ws = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    block_on(async {
        let mut conn = p.db().await;
        for mode in [Mode::Logs, Mode::Json] {
            for (reason, stored) in [
                (
                    Unmeasured::PreTokenizationFailed("private-input --private-arg".into()),
                    "pre_tokenization_failed",
                ),
                (
                    Unmeasured::TokenizerUnavailable("private-input --private-arg".into()),
                    "tokenizer_unavailable",
                ),
            ] {
                for fail_on in [1, 2] {
                    let mut calls = 0;
                    let mut output = Vec::new();
                    let input = b"[ 1, 2 ]";
                    let filtered =
                        tessbit::filter_with_counter(mode, &input[..], &mut output, |_| {
                            calls += 1;
                            if calls == fail_on {
                                Err(reason.clone())
                            } else {
                                Ok(42)
                            }
                        })
                        .unwrap();
                    assert_eq!(calls, fail_on);
                    assert_eq!(filtered.tokens, Err(reason.clone()));
                    ws.record(mode, filtered).await.unwrap();
                    assert_latest_unmeasured(&mut conn, input.len(), output.len(), stored).await;
                }
            }
        }
        assert_eq!(storage_counts(&mut conn).await, (8, 8));
        conn.close().await.unwrap();
    });
    let db = fs::read(p.0.join(".tessbit/tessbit.db")).unwrap();
    assert!(!String::from_utf8_lossy(&db).contains("private-"));
}

#[test]
fn pass_and_filter_fallbacks_store_explicit_unmeasured_states() {
    use tessbit::Mode;
    let p = Project::new();
    p.ok("a", &["init"], "");
    let ws = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    block_on(async {
        let mut conn = p.db().await;
        for (mode, input, reason) in [
            (Mode::Pass, vec![0xff], "streaming_pass"),
            (Mode::Logs, vec![0xff], "invalid_utf8"),
            (Mode::Json, vec![b'a'; 65537], "token_span_too_long"),
            (
                Mode::Logs,
                vec![b'a'; 8 * 1024 * 1024 + 1],
                "input_too_large",
            ),
        ] {
            let mut output = Vec::new();
            let filtered = tessbit::filter_with_counter(mode, &input[..], &mut output, |_| {
                panic!("fallback must not count tokens")
            })
            .unwrap();
            assert_eq!(output, input);
            ws.record(mode, filtered).await.unwrap();
            assert_latest_unmeasured(&mut conn, input.len(), output.len(), reason).await;
        }
        assert_eq!(storage_counts(&mut conn).await, (4, 4));
        conn.close().await.unwrap();
    });
}

#[cfg(unix)]
#[test]
fn failed_output_records_neither_call_nor_measurement() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    for mode in ["pass", "logs", "json"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(["filter", "--mode", mode])
            .env_clear()
            .env("HOME", &p.0)
            .env("USERPROFILE", &p.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(p.0.join("a"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        child.stdin.take().unwrap().write_all(b"[ 1, 2 ]").unwrap();
        let out = bounded_output(child, Duration::from_secs(5));
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(!out.stderr.is_empty());
    }
    block_on(async {
        let mut conn = p.db().await;
        assert_eq!(storage_counts(&mut conn).await, (0, 0));
        conn.close().await.unwrap();
    });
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
            "measurements",
            "schema_version",
            "scope_id",
            "token_measurements",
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
            "savings_percent",
            "tokens"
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
