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
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};
use tessbit::Workspace;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-memory-spaces-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["main", "other"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let fixture = Self(root);
        for args in [
            vec!["init", "--quiet"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "initial",
            ],
            vec!["worktree", "add", "--quiet", "-b", "linked", "../linked"],
        ] {
            let out = Command::new("git")
                .args(args)
                .current_dir(fixture.0.join("main"))
                .env_clear()
                .env("HOME", &fixture.0)
                .env("USERPROFILE", &fixture.0)
                .env("XDG_CONFIG_HOME", fixture.0.join("config"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        fixture
    }

    fn workspace(&self, dir: &str) -> Workspace {
        Workspace::new(&self.0.join(dir), &self.0).unwrap()
    }

    async fn connect(&self) -> SqliteConnection {
        fs::create_dir_all(self.0.join(".tessbit")).unwrap();
        SqliteConnectOptions::new()
            .filename(self.0.join(".tessbit/tessbit.db"))
            .create_if_missing(true)
            .foreign_keys(true)
            .connect()
            .await
            .unwrap()
    }

    async fn v5(&self) -> SqliteConnection {
        let mut conn = self.connect().await;
        for sql in [
            include_str!("../../src/store/001_scope.sql"),
            include_str!("../../src/store/002_filters.sql"),
            include_str!("../../src/store/003_usage.sql"),
            include_str!("../../src/store/004_measurement.sql"),
            include_str!("../../src/store/005_project.sql"),
        ] {
            raw_sql(sql).execute(&mut conn).await.unwrap();
        }
        for dir in ["main", "linked", "other"] {
            let ws = self.workspace(dir);
            query("INSERT INTO scope VALUES (?)")
                .bind(ws.scope_id())
                .execute(&mut conn)
                .await
                .unwrap();
            query("INSERT INTO project VALUES (?) ON CONFLICT DO NOTHING")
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
        raw_sql("INSERT INTO scope VALUES ('unverified-legacy')")
            .execute(&mut conn)
            .await
            .unwrap();
        let main = self.workspace("main");
        for sql in [
            "INSERT INTO filter_event VALUES (41, ?, 1700000000, 'logs', 100, 40)",
            "INSERT INTO token_measurement VALUES (?, 41, 'test', '1', 20, 8, NULL)",
            "INSERT INTO usage VALUES (?, 'response', 1700000000, 'test', 'model', 10, 2, 5)",
        ] {
            query(sql)
                .bind(main.scope_id())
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

async fn selection(conn: &mut SqliteConnection, ws: &Workspace) -> i64 {
    query_scalar("SELECT space_id FROM scope_memory_space WHERE scope_id = ?")
        .bind(ws.scope_id())
        .fetch_one(conn)
        .await
        .unwrap()
}

async fn space(conn: &mut SqliteConnection, ws: &Workspace, name: &str) -> i64 {
    query_scalar("SELECT id FROM memory_space WHERE project_id = ? AND name = ?")
        .bind(ws.project_id())
        .bind(name)
        .fetch_one(conn)
        .await
        .unwrap()
}

async fn history(conn: &mut SqliteConnection) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for sql in [
        "SELECT quote(id) FROM scope ORDER BY id",
        "SELECT quote(scope_id)||quote(project_id) FROM scope_project ORDER BY scope_id",
        "SELECT quote(id)||quote(scope_id)||quote(occurred_at)||quote(mode)||quote(input_bytes)||quote(output_bytes) FROM filter_event ORDER BY id",
        "SELECT quote(scope_id)||quote(call_id)||quote(tokenizer)||quote(tokenizer_version)||quote(input_tokens)||quote(output_tokens)||quote(unmeasured) FROM token_measurement ORDER BY call_id",
        "SELECT quote(scope_id)||quote(response_id)||quote(occurred_at)||quote(provider)||quote(model)||quote(input_tokens)||quote(cached_tokens)||quote(output_tokens) FROM usage ORDER BY response_id",
    ] {
        rows.push(query_scalar(sql).fetch_all(&mut *conn).await.unwrap());
    }
    rows
}

#[test]
fn fresh_linked_worktrees_share_one_default() {
    let fixture = Fixture::new();
    block_on(async {
        let main = fixture.workspace("main");
        let linked = fixture.workspace("linked");
        assert_eq!(main.project_id(), linked.project_id());
        assert_ne!(main.scope_id(), linked.scope_id());
        for ws in [&main, &linked, &main, &linked] {
            ws.init().await.unwrap();
        }
        let mut conn = fixture.connect().await;
        let default = space(&mut conn, &main, "default").await;
        assert_eq!(selection(&mut conn, &main).await, default);
        assert_eq!(selection(&mut conn, &linked).await, default);
        let spaces: i64 = query_scalar("SELECT count(*) FROM memory_space")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(spaces, 1);
        conn.close().await.unwrap();
    });
}

#[test]
fn v5_upgrade_initializes_all_verified_worktrees_without_changing_history() {
    let fixture = Fixture::new();
    block_on(async {
        let mut conn = fixture.v5().await;
        let before = history(&mut conn).await;
        let main = fixture.workspace("main");
        main.init().await.unwrap();
        assert_eq!(history(&mut conn).await, before);
        let default = space(&mut conn, &main, "default").await;
        assert_eq!(selection(&mut conn, &main).await, default);
        assert_eq!(
            selection(&mut conn, &fixture.workspace("linked")).await,
            default
        );
        let other = fixture.workspace("other");
        let other_default = space(&mut conn, &other, "default").await;
        assert_ne!(default, other_default);
        assert_eq!(selection(&mut conn, &other).await, other_default);
        let unverified: i64 = query_scalar(
            "SELECT count(*) FROM scope_memory_space WHERE scope_id = 'unverified-legacy'",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(unverified, 0);
        let version: i64 = query_scalar("PRAGMA user_version")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(version, 16);
        conn.close().await.unwrap();
    });
}

#[test]
fn names_are_unique_within_each_project() {
    let fixture = Fixture::new();
    block_on(async {
        let main = fixture.workspace("main");
        let other = fixture.workspace("other");
        main.init().await.unwrap();
        other.init().await.unwrap();
        let mut conn = fixture.connect().await;
        assert_ne!(main.project_id(), other.project_id());
        assert_ne!(
            space(&mut conn, &main, "default").await,
            space(&mut conn, &other, "default").await
        );
        for ws in [&main, &other] {
            query("INSERT INTO memory_space(project_id, name) VALUES (?, 'notes')")
                .bind(ws.project_id())
                .execute(&mut conn)
                .await
                .unwrap();
            for name in ["default", "notes"] {
                assert!(
                    query("INSERT INTO memory_space(project_id, name) VALUES (?, ?)")
                        .bind(ws.project_id())
                        .bind(name)
                        .execute(&mut conn)
                        .await
                        .is_err()
                );
            }
        }
        assert_ne!(
            space(&mut conn, &main, "notes").await,
            space(&mut conn, &other, "notes").await
        );
        conn.close().await.unwrap();
    });
}

#[test]
fn reinit_preserves_non_default_selection_per_worktree() {
    let fixture = Fixture::new();
    block_on(async {
        let main = fixture.workspace("main");
        let linked = fixture.workspace("linked");
        main.init().await.unwrap();
        linked.init().await.unwrap();
        let mut conn = fixture.connect().await;
        query("INSERT INTO memory_space(project_id, name) VALUES (?, 'notes')")
            .bind(main.project_id())
            .execute(&mut conn)
            .await
            .unwrap();
        let notes = space(&mut conn, &main, "notes").await;
        query("UPDATE scope_memory_space SET space_id = ? WHERE scope_id = ?")
            .bind(notes)
            .bind(main.scope_id())
            .execute(&mut conn)
            .await
            .unwrap();
        for ws in [&main, &linked, &main] {
            ws.init().await.unwrap();
        }
        assert_eq!(selection(&mut conn, &main).await, notes);
        assert_eq!(
            selection(&mut conn, &linked).await,
            space(&mut conn, &linked, "default").await
        );
        conn.close().await.unwrap();
    });
}

#[test]
fn cross_project_selection_fails_and_preserves_previous_selection() {
    let fixture = Fixture::new();
    block_on(async {
        let main = fixture.workspace("main");
        let other = fixture.workspace("other");
        main.init().await.unwrap();
        other.init().await.unwrap();
        let mut conn = fixture.connect().await;
        let before = selection(&mut conn, &main).await;
        let foreign = selection(&mut conn, &other).await;
        assert!(
            query("UPDATE scope_memory_space SET space_id = ? WHERE scope_id = ?")
                .bind(foreign)
                .bind(main.scope_id())
                .execute(&mut conn)
                .await
                .is_err()
        );
        assert_eq!(selection(&mut conn, &main).await, before);
        for sql in [
            "UPDATE scope_memory_space SET project_id = ?1, space_id = ?2 WHERE scope_id = ?3",
            "INSERT OR REPLACE INTO scope_memory_space(project_id, space_id, scope_id) VALUES (?1, ?2, ?3)",
        ] {
            assert!(
                query(sql)
                    .bind(other.project_id())
                    .bind(foreign)
                    .bind(main.scope_id())
                    .execute(&mut conn)
                    .await
                    .is_err()
            );
            assert_eq!(selection(&mut conn, &main).await, before);
        }
        assert!(
            query("UPDATE scope_project SET project_id = ? WHERE scope_id = ?")
                .bind(other.project_id())
                .bind(main.scope_id())
                .execute(&mut conn)
                .await
                .is_err()
        );
        main.init().await.unwrap();
        assert_eq!(selection(&mut conn, &main).await, before);
        assert_eq!(selection(&mut conn, &other).await, foreign);
        conn.close().await.unwrap();
    });
}

#[test]
fn failed_v6_migration_rolls_back_schema_and_preserves_v5_data() {
    let fixture = Fixture::new();
    block_on(async {
        let mut conn = fixture.v5().await;
        let before = history(&mut conn).await;
        raw_sql("CREATE TABLE scope_memory_space(sentinel TEXT)")
            .execute(&mut conn)
            .await
            .unwrap();
        assert!(fixture.workspace("main").init().await.is_err());
        let version: i64 = query_scalar("PRAGMA user_version")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(version, 5);
        assert_eq!(history(&mut conn).await, before);
        let spaces: i64 = query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('memory_space', 'scope_project_membership')",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(spaces, 0);
        conn.close().await.unwrap();
    });
}
