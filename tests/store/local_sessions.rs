use futures_executor::block_on;
use sqlx_core::{
    connection::{ConnectOptions, Connection},
    query::query,
    query_scalar::query_scalar,
    raw_sql::raw_sql,
};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use tessbit::Workspace;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-local-sessions-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["work", "other"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self(root)
    }

    fn workspace(&self, dir: &str) -> Workspace {
        Workspace::new(&self.0.join(dir), &self.0).unwrap()
    }

    fn database(&self) -> PathBuf {
        self.0.join(".tessbit/tessbit.db")
    }

    async fn connect(&self) -> SqliteConnection {
        fs::create_dir_all(self.0.join(".tessbit")).unwrap();
        SqliteConnectOptions::new()
            .filename(self.database())
            .create_if_missing(true)
            .foreign_keys(true)
            .connect()
            .await
            .unwrap()
    }

    async fn legacy(&self, version: usize) -> SqliteConnection {
        let mut conn = self.connect().await;
        for sql in &[
            include_str!("../../src/store/001_scope.sql"),
            include_str!("../../src/store/002_filters.sql"),
            include_str!("../../src/store/003_usage.sql"),
            include_str!("../../src/store/004_measurement.sql"),
            include_str!("../../src/store/005_project.sql"),
            include_str!("../../src/store/006_memory_space.sql"),
        ][..version]
        {
            raw_sql(*sql).execute(&mut conn).await.unwrap();
        }
        let ws = self.workspace("work");
        query("INSERT INTO scope VALUES (?)")
            .bind(ws.scope_id())
            .execute(&mut conn)
            .await
            .unwrap();
        query("INSERT INTO filter_event(scope_id, occurred_at, mode, input_bytes, output_bytes) VALUES (?, 1700000000, 'logs', 100, 40)")
            .bind(ws.scope_id()).execute(&mut conn).await.unwrap();
        query("INSERT INTO usage VALUES (?, 'synthetic-response', 1700000000, 'test', 'model', 10, 2, 5)")
            .bind(ws.scope_id()).execute(&mut conn).await.unwrap();
        if version >= 4 {
            query("INSERT INTO token_measurement(scope_id, call_id, tokenizer, tokenizer_version, input_tokens, output_tokens) VALUES (?, 1, 'test', '1', 20, 8)")
                .bind(ws.scope_id()).execute(&mut conn).await.unwrap();
        }
        if version >= 5 {
            query("INSERT INTO project VALUES (?)")
                .bind(ws.project_id())
                .execute(&mut conn)
                .await
                .unwrap();
            query("INSERT INTO scope_project VALUES (?, ?)")
                .bind(ws.scope_id())
                .bind(ws.project_id())
                .execute(&mut conn)
                .await
                .unwrap();
        }
        if version == 6 {
            query("INSERT INTO memory_space VALUES (42, ?, 'chosen')")
                .bind(ws.project_id())
                .execute(&mut conn)
                .await
                .unwrap();
            query("INSERT INTO scope_memory_space VALUES (?, ?, 42)")
                .bind(ws.scope_id())
                .bind(ws.project_id())
                .execute(&mut conn)
                .await
                .unwrap();
        }
        conn
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn number(conn: &mut SqliteConnection, sql: &'static str) -> i64 {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

#[test]
fn missing_identifiers_never_create_a_database_or_session() {
    let fixture = Fixture::new();
    block_on(async {
        let ws = fixture.workspace("work");
        for initialized in [false, true] {
            if initialized {
                ws.init().await.unwrap();
            }
            for blank in [None, Some(""), Some(" \t\r\n"), Some("\u{2003}\u{3000}")] {
                for (agent, external) in [(blank, Some("external")), (Some("agent"), blank)] {
                    assert_eq!(ws.local_session(agent, external).await.unwrap(), None);
                }
            }
            if !initialized {
                assert!(!fixture.0.join(".tessbit").exists());
                assert!(
                    ws.local_session(Some("agent"), Some("external"))
                        .await
                        .is_err()
                );
                assert!(!fixture.database().exists());
            } else {
                let mut conn = fixture.connect().await;
                assert_eq!(
                    number(&mut conn, "SELECT count(*) FROM local_session").await,
                    0
                );
                let other = fixture.workspace("other");
                assert!(
                    other
                        .local_session(Some("agent"), Some("external"))
                        .await
                        .is_err()
                );
                assert_eq!(number(&mut conn, "SELECT count(*) FROM scope").await, 1);
                conn.close().await.unwrap();
            }
        }
    });
}

#[test]
fn keys_are_exact_scoped_and_store_only_identifiers() {
    let fixture = Fixture::new();
    let synthetic_body = b"SYNTHETIC_CONVERSATION_BODY_must_not_be_collected";
    let history = fixture.0.join("synthetic-history.jsonl");
    fs::write(&history, synthetic_body).unwrap();
    block_on(async {
        let ws = fixture.workspace("work");
        let other = fixture.workspace("other");
        ws.init().await.unwrap();
        other.init().await.unwrap();
        let first = ws
            .local_session(Some("codex"), Some("external"))
            .await
            .unwrap();
        assert!(first.is_some());
        let mut ids = vec![first.unwrap()];
        for (workspace, agent, external) in [
            (&other, "codex", "external"),
            (&ws, "claude", "external"),
            (&ws, "codex", "different"),
            (&ws, "Codex", "external"),
            (&ws, "codex", " external "),
            (&ws, "codex", "quote' -- \u{1f680}"),
        ] {
            let id = workspace
                .local_session(Some(agent), Some(external))
                .await
                .unwrap()
                .unwrap();
            assert!(!ids.contains(&id));
            ids.push(id);
        }
        ws.init().await.unwrap();
        let reopened = fixture.workspace("work");
        assert_eq!(
            reopened
                .local_session(Some("codex"), Some("external"))
                .await
                .unwrap(),
            first
        );
        let mut conn = fixture.connect().await;
        assert_eq!(
            number(&mut conn, "SELECT count(*) FROM local_session").await,
            7
        );
        let columns: Vec<String> =
            query_scalar("SELECT name FROM pragma_table_info('local_session')")
                .fetch_all(&mut conn)
                .await
                .unwrap();
        assert_eq!(columns, ["id", "scope_id", "agent", "external_id"]);
        assert!(query("INSERT INTO local_session(scope_id, agent, external_id) VALUES ('unknown', 'codex', 'external')")
            .execute(&mut conn).await.is_err());
        assert!(query("INSERT INTO local_session(scope_id, agent, external_id) VALUES (?, 'codex', 'external')")
            .bind(ws.scope_id()).execute(&mut conn).await.is_err());
        conn.close().await.unwrap();
    });
    assert_eq!(fs::read(history).unwrap(), synthetic_body);
    assert!(
        !fs::read(fixture.database())
            .unwrap()
            .windows(synthetic_body.len())
            .any(|w| w == synthetic_body)
    );
}

#[test]
fn legacy_upgrades_preserve_history_and_memory_selection() {
    block_on(async {
        for version in 3..=6 {
            let fixture = Fixture::new();
            let mut conn = fixture.legacy(version).await;
            let ws = fixture.workspace("work");
            assert!(
                ws.local_session(Some("codex"), Some("external"))
                    .await
                    .is_err()
            );
            ws.init().await.unwrap();
            for _ in 0..2 {
                assert_eq!(number(&mut conn, "PRAGMA user_version").await, 17);
                assert_eq!(
                    number(&mut conn, "SELECT count(*) FROM local_session").await,
                    0
                );
                assert_eq!(number(&mut conn, "SELECT count(*) FROM scope").await, 1);
                assert_eq!(
                    number(&mut conn, "SELECT sum(input_bytes) FROM filter_event").await,
                    100
                );
                assert_eq!(
                    number(&mut conn, "SELECT sum(output_bytes) FROM filter_event").await,
                    40
                );
                let usage: (String, String, String, i64, i64, i64, i64) = sqlx_core::query_as::query_as(
                    "SELECT response_id, provider, model, occurred_at, input_tokens, cached_tokens, output_tokens FROM usage",
                ).fetch_one(&mut conn).await.unwrap();
                assert_eq!(
                    usage,
                    (
                        "synthetic-response".into(),
                        "test".into(),
                        "model".into(),
                        1700000000,
                        10,
                        2,
                        5
                    )
                );
                assert_eq!(
                    number(&mut conn, "SELECT count(*) FROM token_measurement").await,
                    i64::from(version >= 4)
                );
                if version >= 4 {
                    assert_eq!(
                        number(
                            &mut conn,
                            "SELECT input_tokens FROM token_measurement WHERE call_id = 1"
                        )
                        .await,
                        20
                    );
                    assert_eq!(
                        number(
                            &mut conn,
                            "SELECT output_tokens FROM token_measurement WHERE call_id = 1"
                        )
                        .await,
                        8
                    );
                }
                if version == 6 {
                    assert_eq!(
                        number(&mut conn, "SELECT space_id FROM scope_memory_space").await,
                        42
                    );
                    let name: String = query_scalar("SELECT name FROM memory_space WHERE id = 42")
                        .fetch_one(&mut conn)
                        .await
                        .unwrap();
                    assert_eq!(name, "chosen");
                }
                ws.init().await.unwrap();
            }
            assert!(
                ws.local_session(Some("codex"), Some("external"))
                    .await
                    .unwrap()
                    .is_some()
            );
            conn.close().await.unwrap();
        }
    });
}

#[test]
fn failed_v7_migration_rolls_back_without_changing_v6() {
    let fixture = Fixture::new();
    block_on(async {
        let mut conn = fixture.legacy(6).await;
        raw_sql(
            "CREATE TABLE local_session(sentinel TEXT); INSERT INTO local_session VALUES ('keep')",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        assert!(fixture.workspace("work").init().await.is_err());
        assert_eq!(number(&mut conn, "PRAGMA user_version").await, 6);
        assert_eq!(
            number(&mut conn, "SELECT space_id FROM scope_memory_space").await,
            42
        );
        assert_eq!(
            number(&mut conn, "SELECT sum(input_bytes) FROM filter_event").await,
            100
        );
        assert_eq!(
            number(&mut conn, "SELECT input_tokens FROM usage").await,
            10
        );
        let sentinel: String = query_scalar("SELECT sentinel FROM local_session")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(sentinel, "keep");
        conn.close().await.unwrap();
    });
}

struct Peer(Child);

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "child process timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn session_child() {
    let Some(root) = std::env::var_os("TESSBIT_SESSION_TEST_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let peer = std::env::var("TESSBIT_SESSION_TEST_PEER").unwrap();
    let external = std::env::var("TESSBIT_SESSION_TEST_EXTERNAL").unwrap();
    let ws = Workspace::new(&root.join("work"), &root).unwrap();
    fs::write(root.join(format!("ready-{peer}")), b"ready").unwrap();
    std::io::stdin().read_exact(&mut [0]).unwrap();
    let id = block_on(ws.local_session(Some("codex"), Some(&external)))
        .unwrap()
        .unwrap();
    fs::write(root.join(format!("id-{peer}")), id.to_string()).unwrap();
}

#[test]
fn two_processes_resolve_the_first_event_to_one_session() {
    let fixture = Fixture::new();
    block_on(fixture.workspace("work").init()).unwrap();
    for round in 0..3 {
        let external = format!("synthetic-concurrent-{round}");
        let mut peers: Vec<_> = (0..2)
            .map(|peer| {
                let name = format!("{round}-{peer}");
                let child = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        &crate::child::exact(module_path!(), "session_child"),
                        "--nocapture",
                        "--test-threads=1",
                    ])
                    .env_clear()
                    .env("HOME", &fixture.0)
                    .env("USERPROFILE", &fixture.0)
                    .env("XDG_CONFIG_HOME", fixture.0.join("config"))
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    .env("TESSBIT_SESSION_TEST_ROOT", &fixture.0)
                    .env("TESSBIT_SESSION_TEST_PEER", name)
                    .env("TESSBIT_SESSION_TEST_EXTERNAL", &external)
                    .current_dir(fixture.0.join("work"))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                Peer(child)
            })
            .collect();
        wait_until(|| (0..2).all(|peer| fixture.0.join(format!("ready-{round}-{peer}")).exists()));
        for peer in &mut peers {
            peer.0.stdin.take().unwrap().write_all(b"x").unwrap();
        }
        for peer in &mut peers {
            wait_until(|| peer.0.try_wait().unwrap().is_some());
            crate::child::assert_child_ran_one(&mut peer.0);
        }
        let id = fs::read_to_string(fixture.0.join(format!("id-{round}-0"))).unwrap();
        assert_eq!(
            id,
            fs::read_to_string(fixture.0.join(format!("id-{round}-1"))).unwrap()
        );
        block_on(async {
            let ws = fixture.workspace("work");
            assert_eq!(
                ws.local_session(Some("codex"), Some(&external))
                    .await
                    .unwrap(),
                Some(id.parse().unwrap())
            );
            let mut conn = fixture.connect().await;
            assert_eq!(
                number(&mut conn, "SELECT count(*) FROM local_session").await,
                round + 1
            );
            let count: i64 = query_scalar("SELECT count(*) FROM local_session WHERE scope_id = ? AND agent = 'codex' AND external_id = ?")
                .bind(ws.scope_id()).bind(&external).fetch_one(&mut conn).await.unwrap();
            assert_eq!(count, 1);
            conn.close().await.unwrap();
        });
    }
}

#[test]
fn session_waits_for_a_peer_write_lock_instead_of_failing() {
    let fixture = Fixture::new();
    let ws = fixture.workspace("work");
    block_on(ws.init()).unwrap();
    let mut holder = block_on(fixture.connect());
    block_on(raw_sql("BEGIN IMMEDIATE").execute(&mut holder)).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        block_on(raw_sql("COMMIT").execute(&mut holder)).unwrap();
        block_on(holder.close()).unwrap();
    });
    let id = block_on(ws.local_session(Some("codex"), Some("synthetic-locked"))).unwrap();
    release.join().unwrap();
    assert!(id.is_some());
}

#[test]
fn statistics_give_up_quickly_on_a_busy_database() {
    let fixture = Fixture::new();
    let ws = fixture.workspace("work");
    block_on(ws.init()).unwrap();
    let mut holder = block_on(fixture.connect());
    block_on(raw_sql("BEGIN IMMEDIATE").execute(&mut holder)).unwrap();
    let filtered = tessbit::filter(tessbit::Mode::Logs, &b"a\na\n"[..], std::io::sink()).unwrap();
    let start = Instant::now();
    assert!(block_on(ws.record(tessbit::Mode::Logs, filtered)).is_err());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    block_on(raw_sql("ROLLBACK").execute(&mut holder)).unwrap();
}
