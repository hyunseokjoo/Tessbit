//! Every invocation is a new process with synthetic input and an isolated HOME.
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

const LOGS: &[u8] = b"retrying connection\nretrying connection\nretrying connection\n";
const COMPACT_LOGS: &[u8] = "retrying connection ×3\n".as_bytes();
const JSON: &[u8] = b"{ \"value\": [ 1, 2 ], \"text\": \"synthetic\" }\n";
const COMPACT_JSON: &[u8] = b"{\"value\":[1,2],\"text\":\"synthetic\"}";

struct Fixture {
    root: PathBuf,
    home: PathBuf,
    a: PathBuf,
    b: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-bit-policy-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let fixture = Self {
            home: root.join("home"),
            a: root.join("a"),
            b: root.join("b"),
            root,
        };
        for dir in [&fixture.home, &fixture.a, &fixture.b] {
            fs::create_dir_all(dir).unwrap();
        }
        fixture
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>, cwd: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env("XDG_STATE_HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.home)
            .env("APPDATA", &self.home)
            .env("LOCALAPPDATA", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(cwd);
        command
    }

    fn run(&self, cwd: &Path, args: &[&str], input: &[u8]) -> Output {
        let mut child = self
            .command(env!("CARGO_BIN_EXE_tessbit"), cwd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn ok(&self, cwd: &Path, args: &[&str], input: &[u8]) -> Vec<u8> {
        let result = self.run(cwd, args, input);
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            result.stderr.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    fn filter(&self, cwd: &Path, mode: &str, input: &[u8]) -> Vec<u8> {
        self.ok(cwd, &["filter", "--mode", mode], input)
    }

    fn git(&self, args: &[&str]) {
        let result = self
            .command("git", &self.a)
            .args([
                "-c",
                "user.name=Policy Test",
                "-c",
                "user.email=policy@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn each_bit_survives_repeated_disable_and_enable_in_new_processes() {
    for (name, mode, input, compact, other_mode, other_input, other_compact) in [
        (
            "compression.logs",
            "logs",
            LOGS,
            COMPACT_LOGS,
            "json",
            JSON,
            COMPACT_JSON,
        ),
        (
            "compression.json",
            "json",
            JSON,
            COMPACT_JSON,
            "logs",
            LOGS,
            COMPACT_LOGS,
        ),
    ] {
        let fixture = Fixture::new();
        fixture.ok(&fixture.a, &["init"], b"");
        // Warm the normal execution path before changing its policy.
        assert_eq!(fixture.filter(&fixture.a, mode, input), compact);
        assert_eq!(fixture.filter(&fixture.a, mode, input), compact);
        for _ in 0..2 {
            fixture.ok(&fixture.a, &["bit", "disable", name], b"");
            assert_eq!(fixture.filter(&fixture.a, mode, input), input);
            assert_eq!(
                fixture.filter(&fixture.a, other_mode, other_input),
                other_compact
            );
        }
        // Reinitializing must preserve policy rather than resetting defaults.
        fixture.ok(&fixture.a, &["init"], b"");
        assert_eq!(fixture.filter(&fixture.a, mode, input), input);
        for _ in 0..2 {
            fixture.ok(&fixture.a, &["bit", "enable", name], b"");
            assert_eq!(fixture.filter(&fixture.a, mode, input), compact);
        }
    }
}

#[test]
fn changing_one_scope_does_not_change_another_scope() {
    let fixture = Fixture::new();
    for cwd in [&fixture.a, &fixture.b] {
        fixture.ok(cwd, &["init"], b"");
    }
    fixture.ok(&fixture.a, &["bit", "disable", "compression.logs"], b"");
    fixture.ok(&fixture.b, &["bit", "disable", "compression.json"], b"");
    assert_eq!(fixture.filter(&fixture.a, "logs", LOGS), LOGS);
    assert_eq!(fixture.filter(&fixture.a, "json", JSON), COMPACT_JSON);
    assert_eq!(fixture.filter(&fixture.b, "logs", LOGS), COMPACT_LOGS);
    assert_eq!(fixture.filter(&fixture.b, "json", JSON), JSON);
    fixture.ok(&fixture.a, &["bit", "enable", "compression.logs"], b"");
    assert_eq!(fixture.filter(&fixture.b, "json", JSON), JSON);
}

#[test]
fn worktree_root_and_nested_directory_share_only_their_own_scope() {
    let fixture = Fixture::new();
    fixture.git(&["init", "-q"]);
    fixture.git(&["commit", "-q", "--allow-empty", "-m", "synthetic fixture"]);
    let linked = fixture.root.join("linked");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
    ]);
    let nested = fixture.a.join("nested");
    fs::create_dir(&nested).unwrap();
    fixture.ok(&fixture.a, &["init"], b"");
    fixture.ok(&linked, &["init"], b"");
    fixture.ok(&nested, &["bit", "disable", "compression.logs"], b"");
    assert_eq!(fixture.filter(&fixture.a, "logs", LOGS), LOGS);
    assert_eq!(fixture.filter(&nested, "logs", LOGS), LOGS);
    assert_eq!(fixture.filter(&linked, "logs", LOGS), COMPACT_LOGS);
}

#[test]
fn unknown_names_fail_without_modifying_existing_or_missing_state() {
    let fixture = Fixture::new();
    for action in ["enable", "disable"] {
        let result = fixture.run(&fixture.a, &["bit", action, "compression.unknown"], b"");
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    assert!(!fixture.home.join(".tessbit").exists());
    fixture.ok(&fixture.a, &["init"], b"");
    fixture.ok(&fixture.a, &["bit", "disable", "compression.logs"], b"");
    let db = fixture.home.join(".tessbit/tessbit.db");
    let before = fs::read(&db).unwrap();
    for action in ["enable", "disable"] {
        for name in [
            "compression.unknown",
            "logs",
            "compression.pass",
            "Compression.logs",
            "compression.logs ",
        ] {
            let result = fixture.run(&fixture.a, &["bit", action, name], b"");
            assert!(!result.status.success());
            assert!(result.stdout.is_empty());
            assert!(!result.stderr.is_empty());
            assert_eq!(fs::read(&db).unwrap(), before);
        }
    }
    assert_eq!(fixture.filter(&fixture.a, "logs", LOGS), LOGS);
    assert_eq!(fixture.filter(&fixture.a, "json", JSON), COMPACT_JSON);
}

#[test]
fn disabled_filters_preserve_binary_and_line_endings() {
    let fixture = Fixture::new();
    fixture.ok(&fixture.a, &["init"], b"");
    for (name, mode) in [("compression.logs", "logs"), ("compression.json", "json")] {
        fixture.ok(&fixture.a, &["bit", "disable", name], b"");
        for bytes in [&b""[..], b"\xff\0\r\n", b"same\r\nsame\r\n", JSON] {
            assert_eq!(fixture.filter(&fixture.a, mode, bytes), bytes);
        }
    }
}

#[test]
fn cli_upgrades_v7_to_latest_without_changing_local_sessions() {
    use futures_executor::block_on;
    use sqlx_core::{
        connection::{ConnectOptions, Connection},
        query::query,
        query_scalar::query_scalar,
        raw_sql::raw_sql,
    };
    use sqlx_sqlite::SqliteConnectOptions;

    for legacy in [false, true] {
        let fixture = Fixture::new();
        let db = fixture.home.join(".tessbit/tessbit.db");
        if legacy {
            block_on(async {
                fs::create_dir(db.parent().unwrap()).unwrap();
                let mut conn = SqliteConnectOptions::new()
                    .filename(&db)
                    .create_if_missing(true)
                    .foreign_keys(true)
                    .connect()
                    .await
                    .unwrap();
                for sql in [
                    include_str!("../src/store/001_scope.sql"),
                    include_str!("../src/store/002_filters.sql"),
                    include_str!("../src/store/003_usage.sql"),
                    include_str!("../src/store/004_measurement.sql"),
                    include_str!("../src/store/005_project.sql"),
                    include_str!("../src/store/006_memory_space.sql"),
                    include_str!("../src/store/007_local_session.sql"),
                ] {
                    raw_sql(sql).execute(&mut conn).await.unwrap();
                }
                let ws = tessbit::Workspace::new(&fixture.a, &fixture.home).unwrap();
                query("INSERT INTO scope VALUES (?)")
                    .bind(ws.scope_id())
                    .execute(&mut conn)
                    .await
                    .unwrap();
                query(
                    "INSERT INTO local_session VALUES (42, ?, 'synthetic-agent', 'synthetic-id')",
                )
                .bind(ws.scope_id())
                .execute(&mut conn)
                .await
                .unwrap();
                conn.close().await.unwrap();
            });
            let before = fs::read(&db).unwrap();
            let error = fixture.run(&fixture.a, &["bit", "disable", "compression.logs"], b"");
            assert!(!error.status.success());
            assert!(error.stdout.is_empty());
            assert_eq!(fs::read(&db).unwrap(), before);
        }
        fixture.ok(&fixture.a, &["init"], b"");
        fixture.ok(&fixture.a, &["init"], b"");
        block_on(async {
            let mut conn = SqliteConnectOptions::new()
                .filename(&db)
                .connect()
                .await
                .unwrap();
            let version: i64 = query_scalar("PRAGMA user_version")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(version, 10);
            let rows: i64 = query_scalar("SELECT count(*) FROM bit_policy_disabled")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(rows, 0);
            let sessions: Vec<(i64, String, String)> =
                sqlx_core::query_as::query_as("SELECT id, agent, external_id FROM local_session")
                    .fetch_all(&mut conn)
                    .await
                    .unwrap();
            let expected = if legacy {
                vec![(42, "synthetic-agent".into(), "synthetic-id".into())]
            } else {
                vec![]
            };
            assert_eq!(sessions, expected);
            conn.close().await.unwrap();
        });
        assert_eq!(fixture.filter(&fixture.a, "logs", LOGS), COMPACT_LOGS);
        assert_eq!(fixture.filter(&fixture.a, "json", JSON), COMPACT_JSON);
    }
}

#[test]
fn modes_without_a_bit_never_read_the_policy() {
    let fixture = Fixture::new();
    fixture.ok(&fixture.a, &["init"], b"");
    fs::write(fixture.home.join(".tessbit/tessbit.db"), b"corrupt").unwrap();
    for mode in ["pass", "logs"] {
        let out = fixture.run(&fixture.a, &["filter", "--mode", mode], b"x\nx\nx\n");
        assert!(out.status.success(), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            stderr.contains("bit policy unavailable"),
            mode == "logs",
            "{mode}: {stderr}"
        );
    }
}
