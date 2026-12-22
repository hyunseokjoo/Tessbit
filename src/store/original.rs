use super::Workspace;
use crate::Result;
use sha2::{Digest, Sha256};
use sqlx_core::{connection::Connection, query::query, query_scalar::query_scalar};
use sqlx_sqlite::SqliteConnection;

pub const REFERENCE_PLACEHOLDER: &str = "orig_000000000000";
pub(super) const SHORT_REFERENCE: usize = 17;
const KEEP_ORIGINALS: i64 = 256;
const KEEP_COMPRESSED_BYTES: i64 = 64 * 1024 * 1024;

pub fn restore_hint(reference: &str) -> String {
    format!("tessbit: original stored; restore with: tessbit recall {reference}\n")
}

impl Workspace {
    pub async fn store_original(&self, original: &[u8]) -> Result<String> {
        let mut conn = self
            .existing()
            .await?
            .ok_or("run tessbit init before storing an original")?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        let reference = self.insert_original(&mut tx, original).await?;
        tx.commit().await?;
        Ok(reference)
    }

    pub(super) async fn insert_original(
        &self,
        tx: &mut SqliteConnection,
        original: &[u8],
    ) -> Result<String> {
        let original_bytes = i64::try_from(original.len())?;
        let compressed = zstd::stream::encode_all(original, 0)?;
        let digest = Sha256::digest(original).to_vec();
        let reference = loop {
            let full: String = query_scalar(
                "INSERT INTO stored_original(reference, scope_id, zstd_bytes, original_bytes, sha256)
                 VALUES ('orig_' || lower(hex(randomblob(16))), ?, ?, ?, ?)
                 RETURNING reference",
            )
            .bind(self.scope_id())
            .bind(&compressed)
            .bind(original_bytes)
            .bind(&digest)
            .fetch_one(&mut *tx)
            .await?;
            let short = &full[..SHORT_REFERENCE];
            let sharing: i64 = query_scalar(
                "SELECT count(*) FROM stored_original
                 WHERE scope_id = ? AND reference >= ? AND reference < ? || 'g'",
            )
            .bind(self.scope_id())
            .bind(short)
            .bind(short)
            .fetch_one(&mut *tx)
            .await?;
            if sharing == 1 {
                break short.to_owned();
            }
            query("DELETE FROM stored_original WHERE reference = ?")
                .bind(&full)
                .execute(&mut *tx)
                .await?;
        };
        query(
            "DELETE FROM stored_original WHERE rowid IN (
                 SELECT rowid FROM (
                     SELECT rowid, row_number() OVER newest AS rank,
                            sum(length(zstd_bytes)) OVER newest AS kept
                     FROM stored_original WHERE scope_id = ?1
                     WINDOW newest AS (ORDER BY rowid DESC)
                 ) WHERE rank > 1 AND (rank > ?2 OR kept > ?3))",
        )
        .bind(self.scope_id())
        .bind(KEEP_ORIGINALS)
        .bind(KEEP_COMPRESSED_BYTES)
        .execute(&mut *tx)
        .await?;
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
                assert_eq!(reference.len(), SHORT_REFERENCE);
                assert!(reference.starts_with("orig_"));
                assert!(
                    reference[5..]
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                );
                let row = query(
                    "SELECT * FROM stored_original WHERE scope_id = ? AND substr(reference, 1, 17) = ?",
                )
                .bind(ws.scope_id())
                .bind(&reference)
                .fetch_one(&mut conn)
                .await
                .unwrap();
                assert_eq!(ws.recall(&reference).await.unwrap(), input);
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
                let found: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM stored_original WHERE scope_id = ? AND substr(reference, 1, length(?2)) = ?2)")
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
                assert_eq!(reference[..SHORT_REFERENCE], saved);
                raw_sql("DROP TRIGGER fail_original")
                    .execute(&mut conn)
                    .await
                    .unwrap();
            }
            conn.close().await.unwrap();
        });
    }

    #[test]
    fn each_scope_keeps_only_its_newest_originals() {
        let fixture = Fixture::new();
        block_on(async {
            let a = fixture.workspace("a");
            let b = fixture.workspace("b");
            a.init().await.unwrap();
            b.init().await.unwrap();
            let other = b.store_original(b"other scope").await.unwrap();
            let mut references = Vec::new();
            for n in 0..KEEP_ORIGINALS + 3 {
                references.push(a.store_original(n.to_string().as_bytes()).await.unwrap());
            }
            let mut conn = a.connect().await.unwrap();
            assert_eq!(
                count(&mut conn, "SELECT count(*) FROM stored_original").await,
                KEEP_ORIGINALS + 1
            );
            for evicted in &references[..3] {
                assert!(a.recall(evicted).await.is_err());
            }
            assert_eq!(a.recall(&references[3]).await.unwrap(), b"3");
            let last = KEEP_ORIGINALS + 2;
            assert_eq!(
                a.recall(references.last().unwrap()).await.unwrap(),
                last.to_string().as_bytes()
            );
            assert_eq!(b.recall(&other).await.unwrap(), b"other scope");
            conn.close().await.unwrap();
        });
    }

    #[test]
    fn compressed_bytes_are_bounded_but_the_newest_original_always_stays() {
        let fixture = Fixture::new();
        block_on(async {
            let ws = fixture.workspace("a");
            ws.init().await.unwrap();
            let mut state = 0x9e37_79b9_7f4a_7c15_u64;
            let mut noise = |len: usize| -> Vec<u8> {
                (0..len)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        state as u8
                    })
                    .collect()
            };
            let large = usize::try_from(KEEP_COMPRESSED_BYTES).unwrap() / 2 + 1;
            let first = ws.store_original(&noise(large)).await.unwrap();
            let second_bytes = noise(large);
            let second = ws.store_original(&second_bytes).await.unwrap();
            assert!(ws.recall(&first).await.is_err());
            assert_eq!(ws.recall(&second).await.unwrap(), second_bytes);
            let huge_bytes = noise(usize::try_from(KEEP_COMPRESSED_BYTES).unwrap() + 1);
            let huge = ws.store_original(&huge_bytes).await.unwrap();
            assert!(ws.recall(&second).await.is_err());
            assert_eq!(ws.recall(&huge).await.unwrap(), huge_bytes);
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
