use futures_executor::block_on;
use sha2::{Digest, Sha256};
use sqlx_core::{
    connection::{ConnectOptions, Connection},
    query::query,
    query_scalar::query_scalar,
    raw_sql::raw_sql,
    row::Row,
};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};
use tessbit::Workspace;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-original-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["a", "b", "config"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self(root)
    }

    fn workspace(&self, dir: &str) -> Workspace {
        Workspace::new(&self.0.join(dir), &self.0).unwrap()
    }

    fn call(&self, dir: &str, args: &[&str], input: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(self.0.join(dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn init(&self, dir: &str) {
        let out = self.call(dir, &["init"], b"");
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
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

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn count(conn: &mut SqliteConnection, sql: &'static str) -> i64 {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

fn reference(stderr: &[u8]) -> &str {
    let text = std::str::from_utf8(stderr).unwrap();
    let id = text
        .strip_prefix("tessbit: original stored; restore with: tessbit recall ")
        .unwrap()
        .strip_suffix('\n')
        .unwrap();
    assert_eq!(id.len(), 17);
    assert!(id.starts_with("orig_"));
    assert!(
        id[5..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(text.lines().count(), 1);
    id
}

fn assert_fail_open(out: &Output, input: &[u8]) {
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, input);
    assert_eq!(
        out.stderr,
        b"tessbit: original storage unavailable; returned original input\n"
    );
}

#[test]
fn default_never_retains_and_explicit_storage_preserves_filtered_stdout() {
    let fixture = Fixture::new();
    fixture.init("a");
    block_on(async {
        let mut conn = fixture.db().await;
        for (mode, input, expected) in [
            (
                "json",
                &b"{ \"private\": [ 1, 2 ] }\n"[..],
                &b"{\"private\":[1,2]}"[..],
            ),
            (
                "logs",
                &b"private retry\nprivate retry\n"[..],
                "private retry ×2\n".as_bytes(),
            ),
        ] {
            let before = count(&mut conn, "SELECT count(*) FROM stored_original").await;
            let default = fixture.call("a", &["filter", "--mode", mode], input);
            assert!(default.status.success(), "{default:?}");
            assert_eq!(default.stdout, expected);
            assert_ne!(default.stdout, input);
            assert!(default.stderr.is_empty(), "{default:?}");
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM stored_original").await,
                before
            );
            let stored = fixture.call("a", &["filter", "--store", "--mode", mode], input);
            assert!(stored.status.success(), "{stored:?}");
            assert_eq!(stored.stdout, default.stdout);
            let id = reference(&stored.stderr);
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM stored_original").await,
                before + 1
            );
            let row = query(
                "SELECT * FROM stored_original WHERE scope_id = ? AND substr(reference, 1, 17) = ?",
            )
            .bind(fixture.workspace("a").scope_id())
            .bind(id)
            .fetch_one(&mut conn)
            .await
            .unwrap();
            let compressed: Vec<u8> = row.get("zstd_bytes");
            assert_eq!(zstd::stream::decode_all(&compressed[..]).unwrap(), input);
            assert_eq!(row.get::<i64, _>("original_bytes"), input.len() as i64);
            assert_eq!(
                row.get::<Vec<u8>, _>("sha256"),
                Sha256::digest(input).to_vec()
            );
        }
        conn.close().await.unwrap();
    });
}

#[test]
fn arbitrary_bytes_and_empty_input_are_retained_without_text_conversion() {
    let fixture = Fixture::new();
    fixture.init("a");
    block_on(async {
        let mut conn = fixture.db().await;
        for input in [&b"\xff\0\xfe\r\n\x80"[..], &b""[..], "끝🦀".as_bytes()] {
            for mode in ["pass", "logs", "json"] {
                let args = ["filter", "--mode", mode];
                let default = fixture.call("a", &args, input);
                let stored = fixture.call("a", &["filter", "--mode", mode, "--store"], input);
                assert!(default.status.success() && stored.status.success());
                assert_eq!(default.stdout, input);
                assert_eq!(stored.stdout, default.stdout);
                let id = reference(&stored.stderr);
                let compressed: Vec<u8> = query_scalar(
                    "SELECT zstd_bytes FROM stored_original WHERE scope_id = ? AND substr(reference, 1, 17) = ?",
                )
                .bind(fixture.workspace("a").scope_id())
                .bind(id)
                .fetch_one(&mut conn)
                .await
                .unwrap();
                assert_eq!(zstd::stream::decode_all(&compressed[..]).unwrap(), input);
            }
        }
        assert_eq!(
            count(&mut conn, "SELECT count(*) FROM stored_original").await,
            9
        );
        conn.close().await.unwrap();
    });
}

#[test]
fn storage_write_and_commit_failures_return_only_complete_original_bytes() {
    let fixture = Fixture::new();
    fixture.init("a");
    let input = b"{ \"private-failure\": [ 1, 2 ] }\n";
    block_on(async {
        let saved = fixture
            .workspace("a")
            .store_original(b"already committed")
            .await
            .unwrap();
        let mut conn = fixture.db().await;
        raw_sql("CREATE TABLE original_audit (scope_id TEXT REFERENCES scope(id) DEFERRABLE INITIALLY DEFERRED) STRICT;")
            .execute(&mut conn).await.unwrap();
        for sql in [
            "CREATE TRIGGER fail_original AFTER INSERT ON stored_original BEGIN INSERT INTO original_audit VALUES (NEW.scope_id); SELECT RAISE(ABORT, 'private-trigger-message'); END",
            "CREATE TRIGGER fail_original AFTER INSERT ON stored_original BEGIN INSERT INTO original_audit VALUES ('missing-scope'); END",
        ] {
            raw_sql(sql).execute(&mut conn).await.unwrap();
            let default = fixture.call("a", &["filter", "--mode", "json"], input);
            assert!(default.status.success());
            assert_ne!(default.stdout, input);
            let before_calls = count(&mut conn, "SELECT count(*) FROM filter_event").await;
            let out = fixture.call("a", &["filter", "--mode", "json", "--store"], input);
            assert_fail_open(&out, input);
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM stored_original").await,
                1
            );
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM original_audit").await,
                0
            );
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM filter_event").await,
                before_calls
            );
            let remaining: String = query_scalar("SELECT reference FROM stored_original")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(remaining[..17], *saved);
            raw_sql("DROP TRIGGER fail_original")
                .execute(&mut conn)
                .await
                .unwrap();
        }
        conn.close().await.unwrap();
    });
}

#[test]
fn missing_database_or_unregistered_scope_never_initializes_implicitly() {
    let fixture = Fixture::new();
    let input = b"[ 1, 2 ]\n";
    let default = fixture.call("a", &["filter", "--mode", "json"], input);
    assert!(default.status.success());
    assert_eq!(default.stdout, b"[1,2]");
    assert!(default.stderr.is_empty());
    assert!(!fixture.0.join(".tessbit").exists());
    let out = fixture.call("a", &["filter", "--store", "--mode", "json"], input);
    assert_fail_open(&out, input);
    assert!(!fixture.0.join(".tessbit").exists());
    fixture.init("a");
    let out = fixture.call("b", &["filter", "--store", "--mode", "json"], input);
    assert_fail_open(&out, input);
    block_on(async {
        let mut conn = fixture.db().await;
        assert_eq!(
            count(&mut conn, "SELECT count(*) FROM stored_original").await,
            0
        );
        assert_eq!(count(&mut conn, "SELECT count(*) FROM scope").await, 1);
        conn.close().await.unwrap();
    });
}

#[test]
fn corrupt_database_does_not_leak_errors_or_filtered_output() {
    let fixture = Fixture::new();
    fixture.init("a");
    fs::write(
        fixture.0.join(".tessbit/tessbit.db"),
        b"private-corrupt-database",
    )
    .unwrap();
    let input = b"[ 1, 2 ]\n";
    assert_fail_open(
        &fixture.call("a", &["filter", "--store", "--mode", "json"], input),
        input,
    );
}

#[test]
fn store_without_mode_uses_pass_and_invalid_options_do_not_store() {
    let fixture = Fixture::new();
    fixture.init("a");
    let input = b"[ 1, 2 ]\n";
    let out = fixture.call("a", &["filter", "--store"], input);
    assert!(out.status.success());
    assert_eq!(out.stdout, input);
    reference(&out.stderr);
    for args in [
        vec!["filter", "--store", "--store"],
        vec!["filter", "--store", "--mode", "raw"],
        vec!["filter", "--store", "--mode"],
        vec!["filter", "--store", "--mode", "pass", "--mode", "logs"],
    ] {
        let out = fixture.call("a", &args, b"");
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("orig_"));
    }
    block_on(async {
        let mut conn = fixture.db().await;
        assert_eq!(
            count(&mut conn, "SELECT count(*) FROM stored_original").await,
            1
        );
        conn.close().await.unwrap();
    });
}
