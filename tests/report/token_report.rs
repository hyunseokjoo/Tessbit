use futures_executor::block_on;
use sqlx_core::{connection::ConnectOptions, query::query, raw_sql::raw_sql};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};
use tessbit::{OptimizationStats, Report, Workspace};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-token-report-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["a", "b"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self(root)
    }

    fn workspace(&self, dir: &str) -> Workspace {
        Workspace::new(&self.0.join(dir), &self.0).unwrap()
    }

    async fn db(&self) -> SqliteConnection {
        SqliteConnectOptions::new()
            .filename(self.0.join(".tessbit/tessbit.db"))
            .foreign_keys(true)
            .connect()
            .await
            .unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

enum Measurement<'a> {
    Missing,
    Unmeasured(Option<(&'a str, &'a str)>),
    Measured(&'a str, &'a str, i64, i64),
}

async fn call(
    conn: &mut SqliteConnection,
    ws: &Workspace,
    at: i64,
    mode: &str,
    measurement: Measurement<'_>,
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
    let (tokenizer, version, input, output, reason) = match measurement {
        Measurement::Missing => return,
        Measurement::Unmeasured(identity) => (
            identity.map(|(name, _)| name),
            identity.map(|(_, version)| version),
            None,
            None,
            Some("tokenizer_unavailable"),
        ),
        Measurement::Measured(name, version, input, output) => {
            (Some(name), Some(version), Some(input), Some(output), None)
        }
    };
    query(
        "INSERT INTO token_measurement(scope_id, call_id, tokenizer, tokenizer_version,
                                       input_tokens, output_tokens, unmeasured)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ws.scope_id())
    .bind(id)
    .bind(tokenizer)
    .bind(version)
    .bind(input)
    .bind(output)
    .bind(reason)
    .execute(conn)
    .await
    .unwrap();
}

fn assert_tokens(
    stats: &OptimizationStats,
    counts: (u64, u64),
    totals: Option<(u128, u128, i128, f64)>,
) {
    assert_eq!((stats.measured_calls, stats.unmeasured_calls), counts);
    assert_eq!(stats.input_tokens, totals.map(|t| t.0));
    assert_eq!(stats.output_tokens, totals.map(|t| t.1));
    assert_eq!(stats.saved_tokens, totals.map(|t| t.2));
    assert_eq!(stats.savings_percent, totals.map(|t| t.3));
}

fn assert_classification(report: &Report) {
    assert_eq!(
        report.total.calls,
        report.total.tokens.measured_calls + report.total.tokens.unmeasured_calls
    );
    for filter in &report.filters {
        assert_eq!(
            filter.calls,
            filter.tokens.measured_calls + filter.tokens.unmeasured_calls
        );
    }
    assert_eq!(
        report.total.tokens.measured_calls,
        report
            .measurements
            .iter()
            .map(|m| m.tokens.measured_calls)
            .sum::<u64>()
    );
    assert!(
        report
            .measurements
            .iter()
            .all(|m| m.tokens.unmeasured_calls == 0)
    );
}

#[test]
fn report_uses_weighted_savings_and_counts_each_call_once() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace("a");
        ws.init().await.unwrap();
        let mut conn = p.db().await;
        for (input, output) in [(100, 50), (900, 900)] {
            call(
                &mut conn,
                &ws,
                0,
                "logs",
                Measurement::Measured("tok", "v1", input, output),
            )
            .await;
        }
        call(&mut conn, &ws, 0, "logs", Measurement::Missing).await;
        for daily in [false, true] {
            let report = ws.stats(daily, false).await.unwrap();
            assert_eq!(report.total.calls, 3);
            assert_eq!(report.filters.len(), 1);
            assert_eq!(report.filters[0].calls, 3);
            assert_eq!(report.measurements.len(), 1);
            for stats in [&report.total.tokens, &report.filters[0].tokens] {
                assert_tokens(stats, (2, 1), Some((1000, 950, 50, 5.0)));
            }
            assert_tokens(
                &report.measurements[0].tokens,
                (2, 0),
                Some((1000, 950, 50, 5.0)),
            );
            assert_classification(&report);
        }
    });
}

#[test]
fn increased_token_totals_keep_negative_savings() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace("a");
        ws.init().await.unwrap();
        let mut conn = p.db().await;
        for (input, output) in [(10, 20), (90, 100)] {
            call(
                &mut conn,
                &ws,
                0,
                "json",
                Measurement::Measured("tok", "v1", input, output),
            )
            .await;
        }
        let report = ws.stats(false, false).await.unwrap();
        assert_tokens(&report.total.tokens, (2, 0), Some((100, 120, -20, -20.0)));
        assert_tokens(
            &report.measurements[0].tokens,
            (2, 0),
            Some((100, 120, -20, -20.0)),
        );
    });
}

#[test]
fn unmeasured_is_distinct_from_measured_zero_input() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace("a");
        for initialized in [false, true] {
            if initialized {
                ws.init().await.unwrap();
            }
            let report = ws.stats(false, false).await.unwrap();
            assert_tokens(&report.total.tokens, (0, 0), None);
            assert!(report.measurements.is_empty());
        }
        let mut conn = p.db().await;
        call(&mut conn, &ws, 0, "pass", Measurement::Missing).await;
        call(&mut conn, &ws, 0, "pass", Measurement::Unmeasured(None)).await;
        let report = ws.stats(false, false).await.unwrap();
        assert_tokens(&report.total.tokens, (0, 2), None);
        assert_tokens(&report.filters[0].tokens, (0, 2), None);
        assert!(report.measurements.is_empty());
        for (version, output) in [("v1", 0), ("v2", 7)] {
            call(
                &mut conn,
                &ws,
                0,
                "json",
                Measurement::Measured("tok", version, 0, output),
            )
            .await;
        }
        let report = ws.stats(false, false).await.unwrap();
        assert_tokens(&report.total.tokens, (2, 2), Some((0, 7, -7, 0.0)));
        assert_tokens(&report.measurements[0].tokens, (1, 0), Some((0, 0, 0, 0.0)));
        assert_tokens(
            &report.measurements[1].tokens,
            (1, 0),
            Some((0, 7, -7, 0.0)),
        );
        assert_classification(&report);
    });
}

#[test]
fn token_sums_and_signed_differences_exceed_u64_without_overflow() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace("a");
        ws.init().await.unwrap();
        let mut conn = p.db().await;
        for _ in 0..3 {
            for (mode, input, output) in [("logs", i64::MAX, 0), ("json", 0, i64::MAX)] {
                call(
                    &mut conn,
                    &ws,
                    0,
                    mode,
                    Measurement::Measured("tok", "v1", input, output),
                )
                .await;
            }
        }
        let large = 27_670_116_110_564_327_421;
        for daily in [false, true] {
            let report = ws.stats(daily, false).await.unwrap();
            assert_tokens(&report.total.tokens, (6, 0), Some((large, large, 0, 0.0)));
            assert_tokens(
                &report.measurements[0].tokens,
                (3, 0),
                Some((0, large, -(large as i128), 0.0)),
            );
            assert_tokens(
                &report.measurements[1].tokens,
                (3, 0),
                Some((large, 0, large as i128, 100.0)),
            );
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("27670116110564327421"));
            assert!(json.contains("-27670116110564327421"));
            assert_classification(&report);
        }
    });
}

#[test]
fn missing_and_explicit_unmeasured_calls_are_not_assigned_to_tokenizer_groups() {
    block_on(async {
        let p = Project::new();
        let ws = p.workspace("a");
        ws.init().await.unwrap();
        let mut conn = p.db().await;
        for version in ["v1", "v2"] {
            call(
                &mut conn,
                &ws,
                0,
                "logs",
                Measurement::Measured("tok", version, 10, 5),
            )
            .await;
            call(
                &mut conn,
                &ws,
                0,
                "logs",
                Measurement::Unmeasured(Some(("tok", version))),
            )
            .await;
        }
        call(&mut conn, &ws, 0, "logs", Measurement::Missing).await;
        call(&mut conn, &ws, 0, "pass", Measurement::Unmeasured(None)).await;
        for daily in [false, true] {
            let report = ws.stats(daily, false).await.unwrap();
            assert_eq!(report.total.calls, 6);
            assert_tokens(&report.total.tokens, (2, 4), Some((20, 10, 10, 50.0)));
            assert_eq!(report.filters[0].calls, 5);
            assert_tokens(&report.filters[0].tokens, (2, 3), Some((20, 10, 10, 50.0)));
            assert_eq!(report.filters[1].calls, 1);
            assert_tokens(&report.filters[1].tokens, (0, 1), None);
            assert_eq!(report.measurements.len(), 2);
            for group in &report.measurements {
                assert_tokens(&group.tokens, (1, 0), Some((10, 5, 5, 50.0)));
            }
            assert_classification(&report);
        }
    });
}

#[test]
fn groups_isolate_scope_utc_day_mode_tokenizer_and_version() {
    block_on(async {
        let p = Project::new();
        let a = p.workspace("a");
        let b = p.workspace("b");
        a.init().await.unwrap();
        b.init().await.unwrap();
        let mut conn = p.db().await;
        for (at, mode, tokenizer, version, input) in [
            (86399, "logs", "tok:a", "v1", 10),
            (86400, "logs", "tok:a", "v1", 20),
            (86400, "logs", "tok:a", "v2", 30),
            (86400, "logs", "tok", "a:v1", 40),
            (86400, "json", "tok:a", "v1", 50),
        ] {
            call(
                &mut conn,
                &a,
                at,
                mode,
                Measurement::Measured(tokenizer, version, input, 0),
            )
            .await;
        }
        call(
            &mut conn,
            &b,
            86399,
            "logs",
            Measurement::Measured("tok:a", "v1", 900, 900),
        )
        .await;
        call(&mut conn, &a, 86399, "logs", Measurement::Missing).await;
        call(
            &mut conn,
            &a,
            86400,
            "logs",
            Measurement::Unmeasured(Some(("tok:a", "v1"))),
        )
        .await;
        let all = a.stats(false, false).await.unwrap();
        assert_eq!(all.measurements.len(), 4);
        let daily = a.stats(true, false).await.unwrap();
        assert_eq!(daily.measurements.len(), 5);
        assert_eq!(daily.filters.len(), 3);
        for (report, expected) in [
            (
                &all,
                vec![
                    (None, "json", "tok:a", "v1", 50),
                    (None, "logs", "tok", "a:v1", 40),
                    (None, "logs", "tok:a", "v1", 30),
                    (None, "logs", "tok:a", "v2", 30),
                ],
            ),
            (
                &daily,
                vec![
                    (Some("1970-01-01"), "logs", "tok:a", "v1", 10),
                    (Some("1970-01-02"), "json", "tok:a", "v1", 50),
                    (Some("1970-01-02"), "logs", "tok", "a:v1", 40),
                    (Some("1970-01-02"), "logs", "tok:a", "v1", 20),
                    (Some("1970-01-02"), "logs", "tok:a", "v2", 30),
                ],
            ),
        ] {
            assert_eq!(report.total.calls, 7);
            assert_tokens(&report.total.tokens, (5, 2), Some((150, 0, 150, 100.0)));
            for (group, (day, mode, tokenizer, version, input)) in
                report.measurements.iter().zip(expected)
            {
                assert_eq!(
                    (
                        group.day.as_deref(),
                        group.mode.as_str(),
                        group.tokenizer.as_str(),
                        group.tokenizer_version.as_str()
                    ),
                    (day, mode, tokenizer, version)
                );
                assert_eq!(group.tokens.input_tokens, Some(input));
            }
            assert_classification(report);
        }
        assert_eq!(daily.filters[0].calls, 2);
        assert_tokens(&daily.filters[0].tokens, (1, 1), Some((10, 0, 10, 100.0)));
        assert_eq!(daily.filters[2].calls, 4);
        assert_tokens(&daily.filters[2].tokens, (3, 1), Some((90, 0, 90, 100.0)));
        let other = b.stats(true, false).await.unwrap();
        assert_eq!(other.total.calls, 1);
        assert_tokens(&other.total.tokens, (1, 0), Some((900, 900, 0, 0.0)));
        assert_eq!(other.measurements.len(), 1);
    });
}

#[test]
fn upgraded_v3_calls_remain_unmeasured_alongside_new_measurements() {
    block_on(async {
        let p = Project::new();
        fs::create_dir(p.0.join(".tessbit")).unwrap();
        let ws = p.workspace("a");
        let mut conn = SqliteConnectOptions::new()
            .filename(p.0.join(".tessbit/tessbit.db"))
            .create_if_missing(true)
            .foreign_keys(true)
            .connect()
            .await
            .unwrap();
        for sql in [
            include_str!("../../src/store/001_scope.sql"),
            include_str!("../../src/store/002_filters.sql"),
            include_str!("../../src/store/003_usage.sql"),
        ] {
            raw_sql(sql).execute(&mut conn).await.unwrap();
        }
        query("INSERT INTO scope(id) VALUES (?)")
            .bind(ws.scope_id())
            .execute(&mut conn)
            .await
            .unwrap();
        call(&mut conn, &ws, 0, "logs", Measurement::Missing).await;
        ws.init().await.unwrap();
        call(
            &mut conn,
            &ws,
            0,
            "logs",
            Measurement::Measured("tok", "v1", 100, 50),
        )
        .await;
        call(
            &mut conn,
            &ws,
            0,
            "logs",
            Measurement::Unmeasured(Some(("tok", "v1"))),
        )
        .await;
        let report = ws.stats(false, false).await.unwrap();
        assert_eq!(report.total.calls, 3);
        assert_tokens(&report.total.tokens, (1, 2), Some((100, 50, 50, 50.0)));
        assert_eq!(report.measurements.len(), 1);
        assert_classification(&report);
    });
}
