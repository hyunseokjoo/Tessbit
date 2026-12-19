use futures_executor::block_on;
use sqlx_core::{connection::ConnectOptions, query::query};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};
use tessbit::{ByteCounts, Mode, Workspace, filter};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-report-bytes-{}-{}",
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

    fn cli(&self, daily: bool) -> std::process::Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
        command.arg("stats");
        if daily {
            command.arg("--daily");
        }
        command.arg("--json");
        let out = command
            .current_dir(self.0.join("project"))
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .unwrap();
        eprintln!(
            "profile={} command=stats{} --json exit={:?} stdout={} stderr={}",
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
            if daily { " --daily" } else { "" },
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn insert(
    conn: &mut SqliteConnection,
    ws: &Workspace,
    at: i64,
    mode: &str,
    input: i64,
    output: i64,
) {
    query(
        "INSERT INTO filter_event(scope_id, occurred_at, mode, input_bytes, output_bytes)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(ws.scope_id())
    .bind(at)
    .bind(mode)
    .bind(input)
    .bind(output)
    .execute(conn)
    .await
    .unwrap();
}

async fn assert_overflow(p: &Project, ws: &Workspace) {
    for daily in [false, true] {
        let out = p.cli(daily);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            out.stdout.is_empty(),
            "an error must not emit a partial report"
        );
        assert_eq!(
            String::from_utf8(out.stderr).unwrap().trim(),
            "tessbit: filter input byte total exceeds u64::MAX"
        );
        assert_eq!(
            ws.stats(daily, false).await.unwrap_err().to_string(),
            "filter input byte total exceeds u64::MAX"
        );
    }
}

async fn assert_max(p: &Project, ws: &Workspace, same_output: bool) {
    for daily in [false, true] {
        let report = ws.stats(daily, false).await.unwrap();
        let output = if same_output { u64::MAX } else { 0 };
        let saved = u64::MAX - output;
        assert_eq!(report.total.calls, 3);
        assert_eq!(report.total.bytes.input_bytes, u64::MAX);
        assert_eq!(report.total.bytes.output_bytes, output);
        assert_eq!(report.total.saved_bytes, saved);
        assert_eq!(
            report.total.savings_percent,
            if same_output { 0.0 } else { 100.0 }
        );
        assert_eq!(report.filters.len(), 1);
        assert_eq!(report.filters[0].bytes, report.total.bytes);
        assert_eq!(report.filters[0].saved_bytes, saved);
        let out = p.cli(daily);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert!(out.stderr.is_empty());
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        for row in [&json["total"], &json["filters"][0]] {
            assert_eq!(row["input_bytes"].as_u64(), Some(u64::MAX));
            assert_eq!(row["output_bytes"].as_u64(), Some(output));
            assert_eq!(row["saved_bytes"].as_u64(), Some(saved));
        }
    }
}

#[test]
fn byte_group_overflow_returns_an_error_instead_of_panicking_or_wrapping() {
    block_on(async {
        for same_output in [false, true] {
            eprintln!("case=group_overflow same_output={same_output}");
            let p = Project::new();
            let ws = p.workspace();
            ws.init().await.unwrap();
            let mut conn = p.db().await;
            for input in [i64::MAX, i64::MAX, 2] {
                insert(
                    &mut conn,
                    &ws,
                    0,
                    "logs",
                    input,
                    if same_output { input } else { 0 },
                )
                .await;
            }
            assert_overflow(&p, &ws).await;
        }
    });
}

#[test]
fn report_total_overflow_is_detected_when_individual_groups_fit() {
    block_on(async {
        for split_by_day in [false, true] {
            for final_input in [1, 2] {
                eprintln!(
                    "case=report_total split_by_day={split_by_day} final_input={final_input}"
                );
                let p = Project::new();
                let ws = p.workspace();
                ws.init().await.unwrap();
                let mut conn = p.db().await;
                for ((index, mode), input) in ["logs", "json", "pass"]
                    .into_iter()
                    .enumerate()
                    .zip([i64::MAX, i64::MAX, final_input])
                {
                    let (at, mode) = if split_by_day {
                        (index as i64 * 86400, "logs")
                    } else {
                        (0, mode)
                    };
                    insert(&mut conn, &ws, at, mode, input, 0).await;
                }
                if final_input == 2 {
                    assert_overflow(&p, &ws).await;
                } else {
                    for daily in [false, true] {
                        let report = ws.stats(daily, false).await.unwrap();
                        assert_eq!(report.total.bytes.input_bytes, u64::MAX);
                        assert_eq!(report.total.saved_bytes, u64::MAX);
                        assert_eq!(
                            report.filters.len(),
                            if split_by_day && !daily { 1 } else { 3 }
                        );
                        let out = p.cli(daily);
                        assert_eq!(out.status.code(), Some(0), "{out:?}");
                        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                        assert_eq!(json["total"]["input_bytes"].as_u64(), Some(u64::MAX));
                        assert_eq!(json["total"]["saved_bytes"].as_u64(), Some(u64::MAX));
                    }
                }
            }
        }
    });
}

#[test]
fn u64_max_byte_totals_are_exact_for_api_and_both_cli_reports() {
    block_on(async {
        for same_output in [false, true] {
            let p = Project::new();
            let ws = p.workspace();
            ws.init().await.unwrap();
            let mut conn = p.db().await;
            for input in [i64::MAX, i64::MAX, 1] {
                insert(
                    &mut conn,
                    &ws,
                    0,
                    "logs",
                    input,
                    if same_output { input } else { 0 },
                )
                .await;
            }
            assert_max(&p, &ws, same_output).await;
        }
    });
}

#[test]
fn public_record_preserves_large_valid_calls_and_stats_checks_the_total() {
    block_on(async {
        for final_input in [1, 2] {
            eprintln!("case=public_record final_input={final_input}");
            let p = Project::new();
            let ws = p.workspace();
            ws.init().await.unwrap();
            for input in [i64::MAX as u64, i64::MAX as u64, final_input] {
                let mut filtered = filter(Mode::Pass, std::io::empty(), std::io::sink()).unwrap();
                filtered.bytes = ByteCounts {
                    input_bytes: input,
                    output_bytes: input,
                };
                ws.record(Mode::Pass, filtered).await.unwrap();
            }
            query("UPDATE filter_event SET occurred_at = 0 WHERE scope_id = ?")
                .bind(ws.scope_id())
                .execute(&mut p.db().await)
                .await
                .unwrap();
            if final_input == 1 {
                assert_max(&p, &ws, true).await;
            } else {
                assert_overflow(&p, &ws).await;
            }
        }
    });
}
