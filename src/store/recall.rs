use super::Workspace;
use crate::Result;
use sha2::{Digest, Sha256};
use sqlx_core::{connection::Connection, query::query, row::Row};
use std::io::{Cursor, Read};

const NOT_FOUND: &str = "stored original not found";
const INVALID: &str = "stored original failed integrity verification";

const AMBIGUOUS: &str = "stored original reference is ambiguous; use the full reference";

impl Workspace {
    pub async fn recall(&self, reference: &str) -> Result<Vec<u8>> {
        if !valid_reference(reference) {
            return Err("invalid original reference".into());
        }
        let Some(mut conn) = self.existing().await? else {
            return Err(NOT_FOUND.into());
        };
        let mut rows = query(
            "SELECT zstd_bytes, original_bytes, sha256 FROM stored_original
             WHERE scope_id = ? AND reference >= ? AND reference < ? || 'g' LIMIT 2",
        )
        .bind(self.scope_id())
        .bind(reference)
        .bind(reference)
        .fetch_all(&mut conn)
        .await?;
        let row = match rows.len() {
            0 => return Err(NOT_FOUND.into()),
            1 => rows.remove(0),
            _ => return Err(AMBIGUOUS.into()),
        };
        let compressed: Vec<u8> = row.try_get("zstd_bytes").map_err(|_| INVALID)?;
        let original_bytes: i64 = row.try_get("original_bytes").map_err(|_| INVALID)?;
        let sha256: Vec<u8> = row.try_get("sha256").map_err(|_| INVALID)?;
        restore(&compressed, original_bytes, &sha256)
    }
}

impl Workspace {
    pub async fn forget(&self, reference: &str) -> Result<()> {
        if !valid_reference(reference) {
            return Err("invalid original reference".into());
        }
        let Some(mut conn) = self.existing().await? else {
            return Err(NOT_FOUND.into());
        };
        let mut tx = conn.begin().await?;
        let removed = query(
            "DELETE FROM stored_original
             WHERE scope_id = ? AND reference >= ? AND reference < ? || 'g'",
        )
        .bind(self.scope_id())
        .bind(reference)
        .bind(reference)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        match removed {
            0 => Err(NOT_FOUND.into()),
            1 => Ok(tx.commit().await?),
            _ => Err(AMBIGUOUS.into()),
        }
    }
}

fn valid_reference(reference: &str) -> bool {
    matches!(reference.len(), super::original::SHORT_REFERENCE | 37)
        && reference.starts_with("orig_")
        && reference.as_bytes()[5..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

fn restore(compressed: &[u8], original_bytes: i64, sha256: &[u8]) -> Result<Vec<u8>> {
    let expected = usize::try_from(original_bytes).map_err(|_| INVALID)?;
    let limit = u64::try_from(expected)
        .ok()
        .and_then(|length| length.checked_add(1))
        .ok_or(INVALID)?;
    if !compressed.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) || sha256.len() != 32 {
        return Err(INVALID.into());
    }
    let mut decoder = zstd::stream::read::Decoder::with_buffer(Cursor::new(compressed))
        .map_err(|_| INVALID)?
        .single_frame();
    let mut original = Vec::new();
    decoder
        .by_ref()
        .take(limit)
        .read_to_end(&mut original)
        .map_err(|_| INVALID)?;
    if original.len() != expected
        || decoder.finish().position() != compressed.len() as u64
        || &Sha256::digest(&original)[..] != sha256
    {
        return Err(INVALID.into());
    }
    Ok(original)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_executor::block_on;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    const REFERENCE: &str = "orig_0123456789abcdef0123456789abcdef";
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "tb08-module-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            for directory in ["home", "a", "b"] {
                fs::create_dir(root.join(directory)).unwrap();
            }
            Self(root)
        }
        fn workspace(&self, name: &str) -> Workspace {
            Workspace::new(&self.0.join(name), &self.0.join("home")).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn compressed(bytes: &[u8]) -> Vec<u8> {
        zstd::stream::encode_all(bytes, 1).unwrap()
    }

    #[test]
    fn restores_complete_binary_unicode_and_empty_originals() {
        for original in [
            vec![0, 255, 128, 13, 10, 0],
            "마지막 개행 없음 🦀".as_bytes().to_vec(),
            vec![],
        ] {
            assert_eq!(
                restore(
                    &compressed(&original),
                    original.len() as i64,
                    &Sha256::digest(&original)
                )
                .unwrap(),
                original
            );
        }
    }

    #[test]
    fn validates_the_exact_reference_grammar() {
        assert!(valid_reference(REFERENCE));
        assert!(valid_reference(&REFERENCE[..17]));
        for invalid in [
            "",
            "orig_",
            "orig_0123456789a",
            "orig_0123456789abc",
            "orig_0123456789AB",
            "orig_0123456789ABCDEF0123456789abcdef",
            "orig_0123456789abcdef0123456789abcdeg",
            "orig_0123456789abcdef0123456789abcde",
            "orig_0123456789abcdef0123456789abcdef0",
            "orig_0123456789abcdef0123456789abcde\n",
            "orig_0123456789abcdef0123456789abcdé",
        ] {
            assert!(!valid_reference(invalid), "{invalid:?}");
        }
    }

    #[test]
    fn rejects_every_truncated_frame_and_bad_magic() {
        let original = b"synthetic original with a verified final byte";
        let encoded = compressed(original);
        let hash = Sha256::digest(original);
        for end in 0..encoded.len() {
            assert!(
                restore(&encoded[..end], original.len() as i64, &hash).is_err(),
                "accepted prefix {end}"
            );
        }
        let mut damaged = encoded;
        damaged[0] ^= 1;
        assert!(restore(&damaged, original.len() as i64, &hash).is_err());
    }

    #[test]
    fn rejects_wrong_lengths_hashes_and_trailing_frames() {
        let original = b"synthetic";
        let encoded = compressed(original);
        let hash = Sha256::digest(original);
        for length in [
            -1,
            0,
            original.len() as i64 - 1,
            original.len() as i64 + 1,
            i64::MAX,
        ] {
            assert!(restore(&encoded, length, &hash).is_err());
        }
        for bad_hash in [
            vec![],
            vec![0; 31],
            vec![0; 32],
            vec![0; 33],
            Sha256::digest(b"different").to_vec(),
        ] {
            assert!(restore(&encoded, original.len() as i64, &bad_hash).is_err());
        }
        for suffix in [
            vec![0],
            compressed(b""),
            vec![0x50, 0x2a, 0x4d, 0x18, 0, 0, 0, 0],
        ] {
            let mut trailing = encoded.clone();
            trailing.extend(suffix);
            assert!(restore(&trailing, original.len() as i64, &hash).is_err());
        }
        let mut checksummed = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
        checksummed.include_checksum(true).unwrap();
        std::io::Write::write_all(&mut checksummed, original).unwrap();
        let mut damaged = checksummed.finish().unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        assert!(restore(&damaged, original.len() as i64, &hash).is_err());
    }

    #[test]
    fn scopes_lookup_and_keeps_missing_errors_identical() {
        block_on(async {
            let fixture = Fixture::new();
            let a = fixture.workspace("a");
            let b = fixture.workspace("b");
            a.init().await.unwrap();
            b.init().await.unwrap();
            let mut conn = a.connect().await.unwrap();
            let original = b"\0synthetic\xff";
            query("INSERT INTO stored_original(reference, scope_id, zstd_bytes, original_bytes, sha256) VALUES (?, ?, ?, ?, ?)")
                .bind(REFERENCE)
                .bind(a.scope_id())
                .bind(compressed(original))
                .bind(original.len() as i64)
                .bind(Sha256::digest(original).to_vec())
                .execute(&mut conn)
                .await
                .unwrap();
            assert_eq!(a.recall(REFERENCE).await.unwrap(), original);
            assert_eq!(a.recall(&REFERENCE[..17]).await.unwrap(), original);
            let sibling = "orig_0123456789abffffffffffffffffffff";
            let other = b"sibling with the same short reference";
            query("INSERT INTO stored_original(reference, scope_id, zstd_bytes, original_bytes, sha256) VALUES (?, ?, ?, ?, ?)")
                .bind(sibling)
                .bind(a.scope_id())
                .bind(compressed(other))
                .bind(other.len() as i64)
                .bind(Sha256::digest(other).to_vec())
                .execute(&mut conn)
                .await
                .unwrap();
            assert_eq!(
                a.recall(&REFERENCE[..17]).await.unwrap_err().to_string(),
                AMBIGUOUS
            );
            assert_eq!(a.recall(REFERENCE).await.unwrap(), original);
            assert_eq!(a.recall(sibling).await.unwrap(), other);
            query("DELETE FROM stored_original WHERE reference = ?")
                .bind(sibling)
                .execute(&mut conn)
                .await
                .unwrap();
            let missing = a
                .recall("orig_ffffffffffffffffffffffffffffffff")
                .await
                .unwrap_err()
                .to_string();
            let other_scope = b.recall(REFERENCE).await.unwrap_err().to_string();
            assert_eq!(missing, NOT_FOUND);
            assert_eq!(missing, other_scope);
            query("UPDATE stored_original SET sha256 = ?")
                .bind(vec![0u8; 32])
                .execute(&mut conn)
                .await
                .unwrap();
            assert_eq!(a.recall(REFERENCE).await.unwrap_err().to_string(), INVALID);
        });
    }

    #[test]
    fn missing_database_and_invalid_reference_do_not_create_storage() {
        block_on(async {
            let fixture = Fixture::new();
            let ws = fixture.workspace("a");
            assert_eq!(
                ws.recall(REFERENCE).await.unwrap_err().to_string(),
                NOT_FOUND
            );
            assert_eq!(
                ws.recall("../anything").await.unwrap_err().to_string(),
                "invalid original reference"
            );
            assert!(!fixture.0.join("home/.tessbit").exists());
        });
    }
}
