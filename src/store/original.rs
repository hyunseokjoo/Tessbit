use super::Workspace;
use crate::Result;
use sha2::{Digest, Sha256};
use sqlx_core::{connection::Connection, query_scalar::query_scalar};

impl Workspace {
    /// Retains bytes only on explicit request; returns a reference after commit.
    /// A future lookup must match both `scope_id` and `reference` and validate
    /// `original_bytes` and `sha256` before exposing any decompressed bytes.
    pub async fn store_original(&self, original: &[u8]) -> Result<String> {
        let mut conn = self
            .existing()
            .await?
            .ok_or("run tessbit init before storing an original")?;
        let original_bytes = i64::try_from(original.len())?;
        let compressed = zstd::stream::encode_all(original, 0)?;
        let digest = Sha256::digest(original).to_vec();
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        let reference: String = query_scalar(
            "INSERT INTO stored_original(reference, scope_id, zstd_bytes, original_bytes, sha256)
             VALUES ('orig_' || lower(hex(randomblob(16))), ?, ?, ?, ?)
             RETURNING reference",
        )
        .bind(self.scope_id())
        .bind(compressed)
        .bind(original_bytes)
        .bind(digest)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(reference)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_executor::block_on;
    use sqlx_core::{query::query, raw_sql::raw_sql, row::Row};
    use sqlx_sqlite::SqliteConnection;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
    };

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let root = std::env::temp_dir().join(format!(
                "tessbit-original-unit-{}-{}",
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
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    async fn count(conn: &mut SqliteConnection, sql: &'static str) -> i64 {
        query_scalar(sql).fetch_one(conn).await.unwrap()
    }

    #[test]
    fn arbitrary_bytes_are_compressed_with_exact_length_and_digest() {
        let fixture = Fixture::new();
        block_on(async {
            let ws = fixture.workspace("a");
            ws.init().await.unwrap();
            let mut conn = ws.connect().await.unwrap();
            let arbitrary = (0..=255).cycle().take(16384).collect::<Vec<u8>>();
            for input in [&b""[..], "끝\0🦀".as_bytes(), &arbitrary] {
                let reference = ws.store_original(input).await.unwrap();
                assert_eq!(reference.len(), 37);
                assert!(reference.starts_with("orig_"));
                assert!(
                    reference[5..]
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                );
                let row =
                    query("SELECT * FROM stored_original WHERE scope_id = ? AND reference = ?")
                        .bind(ws.scope_id())
                        .bind(reference)
                        .fetch_one(&mut conn)
                        .await
                        .unwrap();
                let compressed: Vec<u8> = row.get("zstd_bytes");
                assert_eq!(&compressed[..4], &[0x28, 0xb5, 0x2f, 0xfd]);
                assert_eq!(zstd::stream::decode_all(&compressed[..]).unwrap(), input);
                assert_eq!(row.get::<i64, _>("original_bytes"), input.len() as i64);
                assert_eq!(
                    row.get::<Vec<u8>, _>("sha256"),
                    Sha256::digest(input).to_vec()
                );
            }
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM stored_original").await,
                3
            );
            conn.close().await.unwrap();
        });
    }

    #[test]
    fn same_input_has_distinct_references_and_scope_bound_lookup() {
        let fixture = Fixture::new();
        block_on(async {
            let a = fixture.workspace("a");
            let b = fixture.workspace("b");
            a.init().await.unwrap();
            b.init().await.unwrap();
            let first = a.store_original(b"same\xff").await.unwrap();
            let second = a.store_original(b"same\xff").await.unwrap();
            let other = b.store_original(b"same\xff").await.unwrap();
            assert_ne!(first, second);
            assert_ne!(first, other);
            assert_ne!(second, other);
            let mut conn = a.connect().await.unwrap();
            for (scope, reference, expected) in [
                (a.scope_id(), first.as_str(), true),
                (b.scope_id(), other.as_str(), true),
                (b.scope_id(), first.as_str(), false),
                (a.scope_id(), other.as_str(), false),
                (a.scope_id(), "orig_00000000000000000000000000000000", false),
            ] {
                let found: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM stored_original WHERE scope_id = ? AND reference = ?)")
                    .bind(scope).bind(reference).fetch_one(&mut conn).await.unwrap();
                assert_eq!(found, expected);
            }
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM stored_original").await,
                3
            );
            conn.close().await.unwrap();
        });
    }

    #[test]
    fn write_and_commit_failures_leave_no_partial_rows_or_reference() {
        let fixture = Fixture::new();
        block_on(async {
            let ws = fixture.workspace("a");
            ws.init().await.unwrap();
            let saved = ws.store_original(b"already committed").await.unwrap();
            let mut conn = ws.connect().await.unwrap();
            raw_sql("CREATE TABLE original_audit (scope_id TEXT REFERENCES scope(id) DEFERRABLE INITIALLY DEFERRED) STRICT;")
                .execute(&mut conn).await.unwrap();
            for sql in [
                "CREATE TRIGGER fail_original AFTER INSERT ON stored_original BEGIN INSERT INTO original_audit VALUES (NEW.scope_id); SELECT RAISE(ABORT, 'private-trigger-message'); END",
                "CREATE TRIGGER fail_original AFTER INSERT ON stored_original BEGIN INSERT INTO original_audit VALUES ('missing-scope'); END",
            ] {
                raw_sql(sql).execute(&mut conn).await.unwrap();
                assert!(ws.store_original(b"private-input\xff").await.is_err());
                assert_eq!(
                    count(&mut conn, "SELECT count(*) FROM stored_original").await,
                    1
                );
                assert_eq!(
                    count(&mut conn, "SELECT count(*) FROM original_audit").await,
                    0
                );
                let reference: String = query_scalar("SELECT reference FROM stored_original")
                    .fetch_one(&mut conn)
                    .await
                    .unwrap();
                assert_eq!(reference, saved);
                raw_sql("DROP TRIGGER fail_original")
                    .execute(&mut conn)
                    .await
                    .unwrap();
            }
            conn.close().await.unwrap();
        });
    }

    #[test]
    fn uninitialized_scope_does_not_create_a_database_or_register_itself() {
        let fixture = Fixture::new();
        block_on(async {
            let a = fixture.workspace("a");
            assert!(a.store_original(b"private").await.is_err());
            assert!(!a.db.exists());
            a.init().await.unwrap();
            let b = fixture.workspace("b");
            assert!(b.store_original(b"private").await.is_err());
            let mut conn = a.connect().await.unwrap();
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM stored_original").await,
                0
            );
            assert_eq!(count(&mut conn, "SELECT count(*) FROM scope").await, 1);
            conn.close().await.unwrap();
        });
    }
}
