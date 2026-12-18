//! Synthetic contract tests. Shared CLI/module/dependency wiring is required.
use futures_executor::block_on;
use sha2::{Digest, Sha256};
use sqlx_core::{connection::ConnectOptions, query::query, raw_sql::raw_sql};
use sqlx_sqlite::SqliteConnectOptions;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};
use tessbit::Workspace;

const REFERENCE: &str = "orig_0123456789abcdef0123456789abcdef";

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "tb08-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        for name in ["home", "a", "b"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let fixture = Self(root);
        block_on(async {
            fixture.workspace("a").init().await.unwrap();
            fixture.workspace("b").init().await.unwrap();
        });
        fixture
    }
    fn workspace(&self, name: &str) -> Workspace {
        Workspace::new(&self.0.join(name), &self.0.join("home")).unwrap()
    }
    fn db(&self) -> PathBuf {
        self.0.join("home/.tessbit/tessbit.db")
    }
    async fn connection(&self) -> sqlx_sqlite::SqliteConnection {
        SqliteConnectOptions::new()
            .filename(self.db())
            .foreign_keys(true)
            .connect()
            .await
            .unwrap()
    }
    fn insert(&self, compressed: Vec<u8>, length: i64, hash: Vec<u8>) {
        block_on(async {
            let mut conn = self.connection().await;
            // Corrupt rows below deliberately violate the table's CHECK constraints.
            raw_sql("PRAGMA ignore_check_constraints = ON")
                .execute(&mut conn)
                .await
                .unwrap();
            query("INSERT INTO stored_original(reference, scope_id, zstd_bytes, original_bytes, sha256) VALUES (?, ?, ?, ?, ?)")
                .bind(REFERENCE)
                .bind(self.workspace("a").scope_id())
                .bind(compressed)
                .bind(length)
                .bind(hash)
                .execute(&mut conn)
                .await
                .unwrap();
        });
    }
    fn recall(&self, scope: &str, reference: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(["recall", reference])
            .env_clear()
            .env("HOME", self.0.join("home"))
            .env("USERPROFILE", self.0.join("home"))
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(self.0.join(scope))
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn separate_process_recovers_exact_binary_unicode_and_empty_bytes_without_writes() {
    for original in [
        vec![0, 255, 128, 13, 10, 0],
        "개행 없는 원본 🦀".as_bytes().to_vec(),
        vec![],
    ] {
        let fixture = Fixture::new();
        fixture.insert(
            zstd::stream::encode_all(original.as_slice(), 1).unwrap(),
            original.len() as i64,
            Sha256::digest(&original).to_vec(),
        );
        let before = fs::read(fixture.db()).unwrap();
        for _ in 0..2 {
            let output = fixture.recall("a", REFERENCE);
            assert!(output.status.success(), "{output:?}");
            assert_eq!(output.stdout, original);
            assert!(output.stderr.is_empty(), "{output:?}");
        }
        assert_eq!(fs::read(fixture.db()).unwrap(), before);
    }
}

#[test]
fn absent_and_other_scope_have_identical_failure_and_empty_stdout() {
    let fixture = Fixture::new();
    let bytes = b"synthetic private original";
    fixture.insert(
        zstd::stream::encode_all(bytes.as_slice(), 1).unwrap(),
        bytes.len() as i64,
        Sha256::digest(bytes).to_vec(),
    );
    let absent = fixture.recall("a", "orig_ffffffffffffffffffffffffffffffff");
    let other_scope = fixture.recall("b", REFERENCE);
    assert_eq!(absent.status.code(), Some(1));
    assert_eq!(other_scope.status.code(), absent.status.code());
    assert!(absent.stdout.is_empty());
    assert!(other_scope.stdout.is_empty());
    assert_eq!(absent.stderr, b"tessbit: stored original not found\n");
    assert_eq!(other_scope.stderr, absent.stderr);
}

#[test]
fn corrupt_rows_never_emit_a_partial_original() {
    let bytes = b"synthetic prefix that must never reach stdout";
    let encoded = zstd::stream::encode_all(bytes.as_slice(), 1).unwrap();
    let hash = Sha256::digest(bytes).to_vec();
    let mut trailing = encoded.clone();
    trailing.push(0);
    let mut cases = vec![
        (encoded.clone(), -1, hash.clone()),
        (encoded.clone(), bytes.len() as i64 - 1, hash.clone()),
        (encoded.clone(), bytes.len() as i64 + 1, hash.clone()),
        (encoded.clone(), bytes.len() as i64, vec![0; 32]),
        (encoded.clone(), bytes.len() as i64, vec![0; 31]),
        (trailing, bytes.len() as i64, hash.clone()),
    ];
    for end in 0..encoded.len() {
        cases.push((encoded[..end].to_vec(), bytes.len() as i64, hash.clone()));
    }
    for (compressed, length, hash) in cases {
        let fixture = Fixture::new();
        fixture.insert(compressed, length, hash);
        let output = fixture.recall("a", REFERENCE);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(
            output.stderr,
            b"tessbit: stored original failed integrity verification\n"
        );
    }
}

#[test]
fn invalid_references_fail_without_output() {
    let fixture = Fixture::new();
    for reference in [
        "",
        "orig_",
        "orig_0123456789ABCDEF0123456789abcdef",
        "orig_0123456789abcdef0123456789abcdeg",
        "orig_0123456789abcdef0123456789abcdef0",
        "orig_0123456789abcdef0123456789abcde\n",
        "../anything",
        "' OR 1=1 --",
    ] {
        let output = fixture.recall("a", reference);
        assert_eq!(output.status.code(), Some(1), "{reference:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(output.stderr, b"tessbit: invalid original reference\n");
    }
}

#[test]
fn filter_store_reference_recalls_the_exact_original_in_another_process() {
    use std::io::Write;
    let fixture = Fixture::new();
    let input = b"{ \"kept\": [ 1, 2 ] }\n\xff\0";
    let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
        .args(["filter", "--mode", "logs", "--store"])
        .env_clear()
        .env("HOME", fixture.0.join("home"))
        .env("USERPROFILE", fixture.0.join("home"))
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .current_dir(fixture.0.join("a"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let stored = child.wait_with_output().unwrap();
    assert!(stored.status.success(), "{stored:?}");
    let stderr = String::from_utf8(stored.stderr).unwrap();
    let reference = stderr
        .strip_prefix("tessbit: original stored; restore with: tessbit recall ")
        .and_then(|rest| rest.strip_suffix('\n'))
        .unwrap();
    let recalled = fixture.recall("a", reference);
    assert!(recalled.status.success(), "{recalled:?}");
    assert_eq!(recalled.stdout, input);
    let other = fixture.recall("b", reference);
    assert_eq!(other.status.code(), Some(1));
    assert!(other.stdout.is_empty());
}
