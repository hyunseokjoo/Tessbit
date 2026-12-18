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
    process::{Command, Output},
    sync::{
        Arc, Barrier,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tessbit::Workspace;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-project-scope-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("main")).unwrap();
        Self(root)
    }

    fn command(&self, program: &str, dir: &str, args: &[&str]) -> Output {
        Command::new(program)
            .args(args)
            .current_dir(self.0.join(dir))
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .unwrap()
    }

    fn git(&self, args: &[&str]) {
        let out = self.command("git", "main", args);
        assert!(out.status.success(), "{out:?}");
    }

    fn linked() -> Self {
        let fixture = Self::new();
        fixture.git(&["init", "--quiet"]);
        fixture.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "initial",
        ]);
        fixture.git(&["worktree", "add", "--quiet", "-b", "linked", "../linked"]);
        fs::create_dir(fixture.0.join("linked/sub")).unwrap();
        fixture
    }

    fn workspace(&self, dir: &str) -> Workspace {
        Workspace::new(&self.0.join(dir), &self.0).unwrap()
    }

    fn init(&self, dir: &str) -> Output {
        self.command(env!("CARGO_BIN_EXE_tessbit"), dir, &["init"])
    }

    async fn connect(&self) -> SqliteConnection {
        fs::create_dir_all(self.0.join(".tessbit")).unwrap();
        SqliteConnectOptions::new()
            .filename(self.0.join(".tessbit/tessbit.db"))
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(2))
            .connect()
            .await
            .unwrap()
    }

    async fn v4(&self, scopes: &[&str]) -> SqliteConnection {
        let mut conn = self.connect().await;
        for sql in [
            include_str!("../src/store/001_scope.sql"),
            include_str!("../src/store/002_filters.sql"),
            include_str!("../src/store/003_usage.sql"),
            include_str!("../src/store/004_measurement.sql"),
        ] {
            raw_sql(sql).execute(&mut conn).await.unwrap();
        }
        for (index, scope) in scopes.iter().enumerate() {
            query("INSERT INTO scope(id) VALUES (?)")
                .bind(scope.to_string())
                .execute(&mut conn)
                .await
                .unwrap();
            let id = 10 + index as i64 * 7;
            query("INSERT INTO filter_event VALUES (?, ?, 1700000000, 'logs', 100, 40)")
                .bind(id)
                .bind(scope.to_string())
                .execute(&mut conn)
                .await
                .unwrap();
            query("INSERT INTO token_measurement VALUES (?, ?, 'test', '1', 20, 8, NULL)")
                .bind(scope.to_string())
                .bind(id)
                .execute(&mut conn)
                .await
                .unwrap();
            query(
                "INSERT INTO usage VALUES (?, 'response', 1700000000, 'test', 'model', 10, 2, 5)",
            )
            .bind(scope.to_string())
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

async fn bindings(conn: &mut SqliteConnection) -> Vec<(String, String)> {
    sqlx_core::query_as::query_as(
        "SELECT scope_id, project_id FROM scope_project ORDER BY scope_id",
    )
    .fetch_all(conn)
    .await
    .unwrap()
}

async fn history(conn: &mut SqliteConnection) -> Vec<Vec<String>> {
    let mut tables = Vec::new();
    for sql in [
        "SELECT quote(id) FROM scope ORDER BY id",
        "SELECT quote(id)||quote(scope_id)||quote(occurred_at)||quote(mode)||quote(input_bytes)||quote(output_bytes) FROM filter_event ORDER BY id",
        "SELECT quote(scope_id)||quote(response_id)||quote(occurred_at)||quote(provider)||quote(model)||quote(input_tokens)||quote(cached_tokens)||quote(output_tokens) FROM usage ORDER BY scope_id, response_id",
        "SELECT quote(scope_id)||quote(call_id)||quote(tokenizer)||quote(tokenizer_version)||quote(input_tokens)||quote(output_tokens)||quote(unmeasured) FROM token_measurement ORDER BY scope_id, call_id",
        "SELECT quote(name)||quote(seq) FROM sqlite_sequence ORDER BY name",
    ] {
        tables.push(query_scalar(sql).fetch_all(&mut *conn).await.unwrap());
    }
    tables
}

#[test]
fn linked_worktrees_init_once_with_distinct_scopes() {
    let fixture = Fixture::linked();
    let main = fixture.workspace("main");
    let linked = fixture.workspace("linked");
    assert_eq!(main.project_id(), linked.project_id());
    assert_ne!(main.scope_id(), linked.scope_id());
    for dir in ["main", "linked", "linked/sub", "main", "linked"] {
        let out = fixture.init(dir);
        assert!(out.status.success(), "{out:?}");
    }
    block_on(async {
        let mut conn = fixture.connect().await;
        let mut expected = vec![
            (main.scope_id().to_owned(), main.project_id().to_owned()),
            (linked.scope_id().to_owned(), main.project_id().to_owned()),
        ];
        expected.sort();
        assert_eq!(bindings(&mut conn).await, expected);
        assert_eq!(number(&mut conn, "SELECT count(*) FROM project").await, 1);
        assert_eq!(number(&mut conn, "SELECT count(*) FROM scope").await, 2);
        assert_eq!(number(&mut conn, "PRAGMA user_version").await, 14);
        // SQLite enforces both ownership cardinality and referential integrity.
        for (scope, project) in [
            (main.scope_id(), main.project_id()),
            ("missing-scope", main.project_id()),
        ] {
            assert!(
                query("INSERT INTO scope_project VALUES (?, ?)")
                    .bind(scope)
                    .bind(project)
                    .execute(&mut conn)
                    .await
                    .is_err()
            );
        }
        assert!(
            query("UPDATE scope_project SET project_id = 'missing-project'")
                .execute(&mut conn)
                .await
                .is_err()
        );
        conn.close().await.unwrap();
    });
}

#[test]
fn v4_upgrade_links_only_the_current_scope_and_preserves_history() {
    let fixture = Fixture::linked();
    let main = fixture.workspace("main");
    let linked = fixture.workspace("linked");
    block_on(async {
        let mut conn = fixture
            .v4(&[main.scope_id(), linked.scope_id(), "unknown-legacy"])
            .await;
        let before = history(&mut conn).await;
        main.init().await.unwrap();
        assert_eq!(
            bindings(&mut conn).await,
            vec![(main.scope_id().to_owned(), main.project_id().to_owned())]
        );
        assert_eq!(history(&mut conn).await, before);
        linked.init().await.unwrap();
        assert_eq!(history(&mut conn).await, before);
        assert_eq!(bindings(&mut conn).await.len(), 2);
        assert_eq!(
            number(
                &mut conn,
                "SELECT count(*) FROM scope_project WHERE scope_id = 'unknown-legacy'"
            )
            .await,
            0
        );
        for (sql, total) in [
            ("SELECT sum(input_bytes) FROM filter_event", 300),
            ("SELECT sum(output_bytes) FROM filter_event", 120),
            ("SELECT sum(input_tokens) FROM token_measurement", 60),
            ("SELECT sum(output_tokens) FROM token_measurement", 24),
            ("SELECT sum(input_tokens) FROM usage", 30),
            ("SELECT sum(cached_tokens) FROM usage", 6),
            ("SELECT sum(output_tokens) FROM usage", 15),
        ] {
            assert_eq!(number(&mut conn, sql).await, total);
        }
        for ws in [&main, &linked] {
            let report = serde_json::to_value(ws.stats(false).await.unwrap()).unwrap();
            assert_eq!(report["total"]["calls"], 1);
            assert_eq!(report["total"]["input_bytes"], 100);
            assert_eq!(report["usage"][0]["input_tokens"], 10);
            ws.init().await.unwrap();
        }
        assert_eq!(history(&mut conn).await, before);
        conn.close().await.unwrap();
    });
}

#[test]
fn unknown_git_membership_stays_unlinked_until_repair() {
    let fixture = Fixture::linked();
    let original = fixture.workspace("linked");
    // Ids resolve lazily; pin them before the backlink breaks.
    let _ = original.project_id();
    block_on(async {
        let mut conn = fixture.v4(&[original.scope_id()]).await;
        let before = history(&mut conn).await;
        let backlink = fixture.0.join("main/.git/worktrees/linked/gitdir");
        let saved = fs::read(&backlink).unwrap();
        fs::write(&backlink, "missing\n").unwrap();
        let unknown = fixture.workspace("linked");
        assert_eq!(unknown.scope_id(), original.scope_id());
        assert_ne!(unknown.project_id(), original.project_id());
        unknown.init().await.unwrap();
        unknown.init().await.unwrap();
        assert!(bindings(&mut conn).await.is_empty());
        assert_eq!(number(&mut conn, "SELECT count(*) FROM project").await, 0);
        assert_eq!(history(&mut conn).await, before);
        fs::write(&backlink, saved).unwrap();
        fixture.workspace("linked").init().await.unwrap();
        assert_eq!(
            bindings(&mut conn).await,
            vec![(
                original.scope_id().to_owned(),
                original.project_id().to_owned()
            )]
        );
        assert_eq!(history(&mut conn).await, before);
        // A later broken marker preserves an already verified association too.
        fs::write(&backlink, "missing\n").unwrap();
        fixture.workspace("linked").init().await.unwrap();
        assert_eq!(bindings(&mut conn).await[0].1, original.project_id());
        conn.close().await.unwrap();
    });
}

#[test]
fn malformed_git_markers_do_not_claim_fallback_projects() {
    let fixture = Fixture::linked();
    for dir in ["empty/.git", "empty/sub", "fake"] {
        fs::create_dir_all(fixture.0.join(dir)).unwrap();
    }
    fs::copy(fixture.0.join("linked/.git"), fixture.0.join("fake/.git")).unwrap();
    block_on(async {
        for dir in ["empty", "empty/sub", "fake"] {
            fixture.workspace(dir).init().await.unwrap();
        }
        let mut conn = fixture.connect().await;
        assert_eq!(number(&mut conn, "SELECT count(*) FROM scope").await, 3);
        assert!(bindings(&mut conn).await.is_empty());
        assert_eq!(number(&mut conn, "SELECT count(*) FROM project").await, 0);
        // Repairing an empty marker can link the same scope without reassignment.
        let id = fixture.workspace("empty").scope_id().to_owned();
        let out = fixture.command("git", "empty", &["init", "--quiet"]);
        assert!(out.status.success(), "{out:?}");
        let repaired = fixture.workspace("empty");
        assert_eq!(id, repaired.scope_id());
        repaired.init().await.unwrap();
        assert_eq!(
            bindings(&mut conn).await,
            vec![(id, repaired.project_id().to_owned())]
        );
        conn.close().await.unwrap();
    });
}

#[test]
fn ordinary_directories_keep_independent_projects_without_inheritance() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.0.join("main/sub")).unwrap();
    block_on(async {
        let root = fixture.workspace("main");
        let child = fixture.workspace("main/sub");
        assert_ne!(root.scope_id(), child.scope_id());
        assert_ne!(root.project_id(), child.project_id());
        for ws in [&root, &child, &root, &child] {
            ws.init().await.unwrap();
        }
        let mut conn = fixture.connect().await;
        assert_eq!(number(&mut conn, "SELECT count(*) FROM project").await, 2);
        assert_eq!(bindings(&mut conn).await.len(), 2);
        conn.close().await.unwrap();
    });
}

#[test]
fn conflicting_membership_is_preserved_and_the_candidate_project_rolls_back() {
    let fixture = Fixture::new();
    block_on(async {
        let ws = fixture.workspace("main");
        let mut conn = fixture.v4(&[ws.scope_id()]).await;
        let before = history(&mut conn).await;
        raw_sql(include_str!("../src/store/005_project.sql"))
            .execute(&mut conn)
            .await
            .unwrap();
        raw_sql("INSERT INTO project VALUES ('original-project')")
            .execute(&mut conn)
            .await
            .unwrap();
        query("INSERT INTO scope_project VALUES (?, 'original-project')")
            .bind(ws.scope_id())
            .execute(&mut conn)
            .await
            .unwrap();
        for _ in 0..2 {
            let out = fixture.init("main");
            assert!(!out.status.success(), "{out:?}");
            assert!(
                String::from_utf8_lossy(&out.stderr)
                    .contains("scope already belongs to another project")
            );
            assert_eq!(
                bindings(&mut conn).await,
                vec![(ws.scope_id().to_owned(), "original-project".to_owned())]
            );
            assert_eq!(number(&mut conn, "SELECT count(*) FROM project").await, 1);
            assert_eq!(history(&mut conn).await, before);
        }
        conn.close().await.unwrap();
    });
}

#[test]
fn failed_v5_migration_preserves_v4_and_all_history() {
    let fixture = Fixture::new();
    block_on(async {
        let ws = fixture.workspace("main");
        let mut conn = fixture.v4(&[ws.scope_id()]).await;
        let before = history(&mut conn).await;
        raw_sql("CREATE TABLE scope_project(sentinel TEXT)")
            .execute(&mut conn)
            .await
            .unwrap();
        assert!(ws.init().await.is_err());
        assert_eq!(number(&mut conn, "PRAGMA user_version").await, 4);
        assert_eq!(
            number(
                &mut conn,
                "SELECT count(*) FROM sqlite_master WHERE name = 'project'"
            )
            .await,
            0
        );
        assert_eq!(history(&mut conn).await, before);
        conn.close().await.unwrap();
    });
}

#[test]
fn failed_link_rolls_back_scope_and_project_registration() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.0.join("other")).unwrap();
    block_on(async {
        fixture.workspace("main").init().await.unwrap();
        let mut conn = fixture.connect().await;
        let before = bindings(&mut conn).await;
        raw_sql("CREATE TRIGGER reject_link BEFORE INSERT ON scope_project BEGIN SELECT RAISE(ABORT, 'test failure'); END")
            .execute(&mut conn).await.unwrap();
        assert!(fixture.workspace("other").init().await.is_err());
        assert_eq!(bindings(&mut conn).await, before);
        assert_eq!(number(&mut conn, "SELECT count(*) FROM scope").await, 1);
        assert_eq!(number(&mut conn, "SELECT count(*) FROM project").await, 1);
        conn.close().await.unwrap();
    });
}

#[test]
fn concurrent_init_creates_one_binding() {
    let fixture = Fixture::linked();
    let barrier = Arc::new(Barrier::new(2));
    std::thread::scope(|threads| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let ws = fixture.workspace("linked");
                let barrier = Arc::clone(&barrier);
                threads.spawn(move || {
                    barrier.wait();
                    block_on(ws.init()).unwrap();
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    });
    block_on(async {
        let mut conn = fixture.connect().await;
        assert_eq!(bindings(&mut conn).await.len(), 1);
        assert_eq!(number(&mut conn, "SELECT count(*) FROM scope").await, 1);
        assert_eq!(number(&mut conn, "SELECT count(*) FROM project").await, 1);
        conn.close().await.unwrap();
    });
}
