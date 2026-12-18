use futures_executor::block_on;
use sqlx_core::{connection::ConnectOptions, query::query};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};
use tessbit::{FilterStats, MeasurementStats, OptimizationStats, Report, Workspace};

#[path = "../src/display.rs"]
mod display;

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-stats-display-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("project")).unwrap();
        Self(root)
    }

    fn workspace(&self) -> Workspace {
        Workspace::new(&self.0.join("project"), &self.0).unwrap()
    }

    async fn db(&self) -> SqliteConnection {
        SqliteConnectOptions::new()
            .filename(self.0.join(".tessbit/tessbit.db"))
            .foreign_keys(true)
            .connect()
            .await
            .unwrap()
    }

    fn cli(&self, args: &[&str], input: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .current_dir(self.0.join("project"))
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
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
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn stats(&self, daily: bool) -> String {
        self.cli(
            if daily {
                &["stats", "--daily"]
            } else {
                &["stats"]
            },
            "",
        )
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

// Stable stored measurements exercise the actual CLI independently of tokenizer changes.
async fn call(
    conn: &mut SqliteConnection,
    ws: &Workspace,
    day: i64,
    mode: &str,
    measurement: Option<(i64, i64, &str)>,
) {
    let id = query(
        "INSERT INTO filter_event(scope_id, occurred_at, mode, input_bytes, output_bytes)
         VALUES (?, ?, ?, 100, 50)",
    )
    .bind(ws.scope_id())
    .bind(day * 86400)
    .bind(mode)
    .execute(&mut *conn)
    .await
    .unwrap()
    .last_insert_rowid();
    if let Some((input, output, version)) = measurement {
        query(
            "INSERT INTO token_measurement(scope_id, call_id, tokenizer, tokenizer_version,
                                          input_tokens, output_tokens)
             VALUES (?, ?, 'fixture-tokenizer', ?, ?, ?)",
        )
        .bind(ws.scope_id())
        .bind(id)
        .bind(version)
        .bind(input)
        .bind(output)
        .execute(conn)
        .await
        .unwrap();
    }
}

fn rows<'a>(output: &'a str, heading: &str) -> Vec<Vec<&'a str>> {
    output
        .split_once(heading)
        .unwrap()
        .1
        .split("\n\n")
        .next()
        .unwrap()
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|cells| {
            cells
                .first()
                .is_some_and(|day| *day == "-" || (day.len() == 10 && day.as_bytes()[4] == b'-'))
        })
        .collect()
}

#[test]
fn mixed_modes_show_weighted_totals_and_utc_days_in_both_cli_tables() {
    block_on(async {
        let p = Project::new();
        p.cli(&["init"], "");
        let ws = p.workspace();
        let mut conn = p.db().await;
        call(&mut conn, &ws, 0, "logs", Some((1000, 500, "v1"))).await;
        call(&mut conn, &ws, 1, "logs", Some((5000, 1000, "v2"))).await;
        call(&mut conn, &ws, 0, "json", Some((4000, 2000, "v1"))).await;
        call(&mut conn, &ws, 0, "logs", None).await;
        call(&mut conn, &ws, 1, "json", None).await;
        // Explicitly unmeasured calls and legacy calls both belong in the counts.
        query(
            "INSERT INTO token_measurement(scope_id, call_id, unmeasured)
             SELECT scope_id, id, 'tokenizer_unavailable' FROM filter_event
             WHERE scope_id = ? AND mode = 'json' AND occurred_at = 86400",
        )
        .bind(ws.scope_id())
        .execute(&mut conn)
        .await
        .unwrap();
        for daily in [false, true] {
            let output = p.stats(daily);
            eprintln!(
                "tessbit stats{}\n{output}",
                if daily { " --daily" } else { "" }
            );
            let tokens = rows(&output, "Tool output token estimates\n");
            assert_eq!(
                tokens.last().unwrap(),
                &["-", "all", "3", "2", "10000", "3500", "6500", "65.00%"]
            );
            let expected = if daily {
                vec![
                    vec![
                        "1970-01-01",
                        "json",
                        "1",
                        "0",
                        "4000",
                        "2000",
                        "2000",
                        "50.00%",
                    ],
                    vec![
                        "1970-01-01",
                        "logs",
                        "1",
                        "1",
                        "1000",
                        "500",
                        "500",
                        "50.00%",
                    ],
                    vec!["1970-01-02", "json", "0", "1", "-", "-", "-", "-"],
                    vec![
                        "1970-01-02",
                        "logs",
                        "1",
                        "0",
                        "5000",
                        "1000",
                        "4000",
                        "80.00%",
                    ],
                ]
            } else {
                vec![
                    vec!["-", "json", "1", "1", "4000", "2000", "2000", "50.00%"],
                    vec!["-", "logs", "2", "1", "6000", "1500", "4500", "75.00%"],
                ]
            };
            assert_eq!(tokens[..tokens.len() - 1], expected);
            assert_eq!(
                rows(&output, "Filter bytes\n").last().unwrap(),
                &["-", "all", "5", "500", "250", "250", "50.00%"]
            );
            let day = if daily { "1970-01-01" } else { "-" };
            assert_eq!(
                rows(&output, "Tool output tokenizers (measured calls)\n"),
                vec![
                    vec![day, "json", "fixture-tokenizer", "v1", "1"],
                    vec![day, "logs", "fixture-tokenizer", "v1", "1"],
                    vec![
                        if daily { "1970-01-02" } else { "-" },
                        "logs",
                        "fixture-tokenizer",
                        "v2",
                        "1"
                    ],
                ]
            );
        }
    });
}

#[test]
fn empty_and_all_unmeasured_history_are_distinct_from_measured_zero() {
    block_on(async {
        let p = Project::new();
        for initialized in [false, true] {
            if initialized {
                p.cli(&["init"], "");
            }
            for daily in [false, true] {
                let output = p.stats(daily);
                assert_eq!(
                    rows(&output, "Tool output token estimates\n"),
                    vec![vec!["-", "all", "0", "0", "-", "-", "-", "-"],]
                );
                assert!(output.contains("None recorded\n"));
            }
        }
        let ws = p.workspace();
        let mut conn = p.db().await;
        call(&mut conn, &ws, 0, "logs", None).await;
        for daily in [false, true] {
            let output = p.stats(daily);
            assert_eq!(
                rows(&output, "Tool output token estimates\n")
                    .last()
                    .unwrap(),
                &["-", "all", "0", "1", "-", "-", "-", "-"]
            );
            assert!(output.contains("None recorded\n"));
        }
        call(&mut conn, &ws, 0, "json", Some((0, 0, "v1"))).await;
        for daily in [false, true] {
            assert_eq!(
                rows(&p.stats(daily), "Tool output token estimates\n")
                    .last()
                    .unwrap(),
                &["-", "all", "1", "1", "0", "0", "0", "0.00%"]
            );
        }
    });
}

#[test]
fn increased_tool_tokens_keep_negative_savings_separate_from_model_usage() {
    block_on(async {
        let p = Project::new();
        p.cli(&["init"], "");
        let ws = p.workspace();
        call(&mut p.db().await, &ws, 0, "json", Some((100, 120, "v1"))).await;
        p.cli(&["usage", "import"], r#"{"id":"response","provider":"provider","model":"model","created_at":0,"usage":{"input_tokens":900,"input_tokens_details":{"cached_tokens":600},"output_tokens":40}}"#);
        for daily in [false, true] {
            let output = p.stats(daily);
            assert_eq!(
                rows(&output, "Tool output token estimates\n")
                    .last()
                    .unwrap(),
                &["-", "all", "1", "0", "100", "120", "-20", "-20.00%"]
            );
            assert_eq!(
                output
                    .split_once("Reported tokens\n")
                    .unwrap()
                    .1
                    .split_whitespace()
                    .collect::<Vec<_>>(),
                [
                    if daily { "1970-01-01" } else { "-" },
                    "provider",
                    "model",
                    "responses=1",
                    "input=900",
                    "cached=600",
                    "uncached=300",
                    "output=40"
                ]
            );
            assert_eq!(
                rows(&output, "Filter bytes\n").last().unwrap(),
                &["-", "all", "1", "100", "50", "50", "50.00%"]
            );
        }
    });
}

#[test]
fn real_filters_display_the_recorded_tokenizer_version() {
    let p = Project::new();
    p.cli(&["init"], "");
    p.cli(
        &["filter", "--mode", "logs"],
        &"retrying connection\n".repeat(10),
    );
    p.cli(&["filter", "--mode", "json"], "{ \"ok\": true }");
    for daily in [false, true] {
        let output = p.stats(daily);
        let tokenizers = rows(&output, "Tool output tokenizers (measured calls)\n");
        assert_eq!(tokenizers.len(), 2);
        for row in tokenizers {
            assert_eq!(&row[2..], &["o200k_base", "tiktoken-rs", "0.12.1", "1"]);
        }
        assert_eq!(
            rows(&output, "Tool output token estimates\n")
                .last()
                .unwrap()[2..4],
            ["2", "0"]
        );
    }
}

#[test]
fn display_uses_report_values_verbatim_including_large_and_signed_totals() {
    let stats = || OptimizationStats {
        measured_calls: 7,
        unmeasured_calls: 4,
        input_tokens: Some(u128::from(u64::MAX) + 1),
        output_tokens: Some(u128::from(u64::MAX) + 2),
        saved_tokens: Some(-123),
        savings_percent: Some(-12.34),
    };
    let report = Report {
        schema_version: 1,
        scope_id: "test".into(),
        daily: false,
        total: FilterStats {
            mode: "all".into(),
            tokens: stats(),
            ..Default::default()
        },
        filters: vec![FilterStats {
            mode: "logs".into(),
            tokens: stats(),
            ..Default::default()
        }],
        measurements: vec![MeasurementStats {
            day: None,
            mode: "logs".into(),
            tokenizer: "other-tokenizer".into(),
            tokenizer_version: "future-version".into(),
            tokens: OptimizationStats {
                measured_calls: 2,
                ..Default::default()
            },
        }],
        usage: vec![],
    };
    let mut out = Vec::new();
    display::stats(&mut out, &report).unwrap();
    let output = String::from_utf8(out).unwrap();
    let tokens = rows(&output, "Tool output token estimates\n");
    assert_eq!(tokens.len(), 2);
    for row in tokens {
        assert_eq!(
            &row[2..],
            &[
                "7",
                "4",
                "18446744073709551616",
                "18446744073709551617",
                "-123",
                "-12.34%"
            ]
        );
    }
    assert_eq!(
        rows(&output, "Tool output tokenizers (measured calls)\n"),
        vec![vec!["-", "logs", "other-tokenizer", "future-version", "2"],]
    );
}
