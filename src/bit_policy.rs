//! Scope-local policy shared by the CLI and future Hook callers.
//!
//! The v10 `bit_policy_disabled` table stores only disabled registered Bits.
//! Absence of a row means enabled; CLI and Hook callers share the same gate.

use crate::{Filtered, Mode, Result, Workspace};
use sqlx_core::{query::query, query_scalar::query_scalar};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bit {
    CompressionLogs,
    CompressionJson,
}

impl Bit {
    pub fn name(self) -> &'static str {
        match self {
            Self::CompressionLogs => "compression.logs",
            Self::CompressionJson => "compression.json",
        }
    }

    pub fn for_mode(mode: Mode) -> Option<Self> {
        match mode {
            Mode::Logs => Some(Self::CompressionLogs),
            Mode::Json => Some(Self::CompressionJson),
            _ => None,
        }
    }
}

impl TryFrom<&str> for Bit {
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn try_from(name: &str) -> Result<Self> {
        match name {
            "compression.logs" => Ok(Self::CompressionLogs),
            "compression.json" => Ok(Self::CompressionJson),
            _ => Err(format!("unknown Bit: {name}").into()),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BitPolicy {
    disabled: BTreeSet<Bit>,
}

impl BitPolicy {
    pub fn is_enabled(&self, bit: Bit) -> bool {
        !self.disabled.contains(&bit)
    }

    pub fn set_enabled(&mut self, bit: Bit, enabled: bool) {
        if enabled {
            self.disabled.remove(&bit);
        } else {
            self.disabled.insert(bit);
        }
    }

    /// The enabled callback owns transformation and any cache lookup.
    /// A disabled Bit streams the original bytes without invoking that callback.
    pub fn filter_with<R: Read, W: Write>(
        &self,
        mode: Mode,
        input: R,
        output: W,
        enabled_filter: impl FnOnce(Mode, R, W) -> io::Result<Filtered>,
    ) -> io::Result<Filtered> {
        match Bit::for_mode(mode) {
            Some(bit) if !self.is_enabled(bit) => crate::filter(Mode::Pass, input, output),
            // Modes without a Bit have nothing to toggle and always apply.
            _ => enabled_filter(mode, input, output),
        }
    }
}

impl Workspace {
    /// Read current policy each time, including when a process has a warm cache.
    /// Uninitialized scopes retain the existing default filter behavior.
    pub async fn bit_policy(&self) -> Result<BitPolicy> {
        let mut policy = BitPolicy::default();
        let Some(mut conn) = self.existing().await? else {
            return Ok(policy);
        };
        let names: Vec<String> =
            query_scalar("SELECT name FROM bit_policy_disabled WHERE scope_id = ?")
                .bind(self.scope_id())
                .fetch_all(&mut conn)
                .await?;
        for name in names {
            policy.set_enabled(Bit::try_from(name.as_str())?, false);
        }
        Ok(policy)
    }

    /// Persist a target state, rather than toggling the previous state.
    /// Validate the name before opening the database or changing anything.
    pub async fn set_bit_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        let bit = Bit::try_from(name)?;
        let mut conn = self.existing().await?.ok_or("run tessbit init first")?;
        let sql = if enabled {
            "DELETE FROM bit_policy_disabled WHERE scope_id = ? AND name = ?"
        } else {
            "INSERT INTO bit_policy_disabled(scope_id, name) VALUES (?, ?)
             ON CONFLICT(scope_id, name) DO NOTHING"
        };
        query(sql)
            .bind(self.scope_id())
            .bind(bit.name())
            .execute(&mut conn)
            .await?;
        Ok(())
    }

    /// CLI and Hook entry point: load policy before the enabled/cache callback.
    pub async fn filter_with_policy<R: Read, W: Write>(
        &self,
        mode: Mode,
        input: R,
        output: W,
        enabled_filter: impl FnOnce(Mode, R, W) -> io::Result<Filtered>,
    ) -> Result<Filtered> {
        Ok(self
            .bit_policy()
            .await?
            .filter_with(mode, input, output, enabled_filter)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                "tessbit-bit-policy-unit-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn workspace(&self, name: &str) -> Workspace {
            let cwd = self.0.join(name);
            fs::create_dir_all(&cwd).unwrap();
            Workspace::new(&cwd, &self.0).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn registered_modes_default_to_enabled() {
        let policy = BitPolicy::default();
        for (mode, name) in [
            (Mode::Logs, "compression.logs"),
            (Mode::Json, "compression.json"),
        ] {
            let bit = Bit::for_mode(mode).unwrap();
            assert_eq!(bit.name(), name);
            assert_eq!(Bit::try_from(name).unwrap(), bit);
            assert!(policy.is_enabled(bit));
        }
        assert_eq!(Bit::for_mode(Mode::Pass), None);
        for name in [
            "",
            "logs",
            "compression.pass",
            "Compression.logs",
            "compression.logs ",
        ] {
            assert!(Bit::try_from(name).is_err());
        }
    }

    #[test]
    fn repeated_target_states_leave_the_other_mode_unchanged() {
        for bit in [Bit::CompressionLogs, Bit::CompressionJson] {
            let mut policy = BitPolicy::default();
            for _ in 0..2 {
                policy.set_enabled(bit, false);
            }
            for other in [Bit::CompressionLogs, Bit::CompressionJson] {
                assert_eq!(policy.is_enabled(other), other != bit);
            }
            for _ in 0..2 {
                policy.set_enabled(bit, true);
            }
            assert_eq!(policy, BitPolicy::default());
        }
    }

    #[test]
    fn disabled_modes_preserve_arbitrary_bytes_and_counts() {
        for mode in [Mode::Logs, Mode::Json] {
            let mut policy = BitPolicy::default();
            policy.set_enabled(Bit::for_mode(mode).unwrap(), false);
            for bytes in [
                &b""[..],
                b"\xff\0\r\n",
                b"repeat\nrepeat\n",
                b"{ \"a\": 1 }\n",
            ] {
                let mut output = Vec::new();
                let result = policy
                    .filter_with(mode, bytes, &mut output, |_, _, _| {
                        panic!("disabled filters must bypass transformation and cache")
                    })
                    .unwrap();
                assert_eq!(output, bytes);
                assert_eq!(result.bytes.input_bytes, bytes.len() as u64);
                assert_eq!(result.bytes.output_bytes, bytes.len() as u64);
            }
        }
    }

    #[test]
    fn persisted_states_are_idempotent_and_scope_local() {
        futures_executor::block_on(async {
            let fixture = Fixture::new();
            let ws = fixture.workspace("a");
            let other = fixture.workspace("b");
            ws.init().await.unwrap();
            other.init().await.unwrap();
            for (target, independent) in [
                (Bit::CompressionLogs, Bit::CompressionJson),
                (Bit::CompressionJson, Bit::CompressionLogs),
            ] {
                for _ in 0..2 {
                    ws.set_bit_enabled(target.name(), false).await.unwrap();
                }
                let reopened = fixture.workspace("a");
                let policy = reopened.bit_policy().await.unwrap();
                assert!(!policy.is_enabled(target));
                assert!(policy.is_enabled(independent));
                assert_eq!(other.bit_policy().await.unwrap(), BitPolicy::default());
                let before = fs::read(fixture.0.join(".tessbit/tessbit.db")).unwrap();
                for enabled in [false, true] {
                    assert!(
                        ws.set_bit_enabled("compression.unknown", enabled)
                            .await
                            .is_err()
                    );
                }
                assert_eq!(
                    fs::read(fixture.0.join(".tessbit/tessbit.db")).unwrap(),
                    before
                );
                assert_eq!(ws.bit_policy().await.unwrap(), policy);
                for _ in 0..2 {
                    reopened.set_bit_enabled(target.name(), true).await.unwrap();
                }
                assert_eq!(ws.bit_policy().await.unwrap(), BitPolicy::default());
            }
        });
    }

    #[test]
    fn unknown_and_uninitialized_commands_create_no_state() {
        futures_executor::block_on(async {
            let fixture = Fixture::new();
            let ws = fixture.workspace("a");
            assert_eq!(ws.bit_policy().await.unwrap(), BitPolicy::default());
            for enabled in [false, true] {
                assert!(
                    ws.set_bit_enabled("unknown", enabled)
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains("unknown Bit")
                );
                assert!(
                    ws.set_bit_enabled("compression.logs", enabled)
                        .await
                        .is_err()
                );
            }
            assert!(!fixture.0.join(".tessbit").exists());
        });
    }

    #[test]
    fn v7_upgrade_to_latest_preserves_local_sessions_and_default_policy() {
        use sqlx_core::{connection::ConnectOptions, raw_sql::raw_sql};
        use sqlx_sqlite::SqliteConnectOptions;

        futures_executor::block_on(async {
            let fixture = Fixture::new();
            let ws = fixture.workspace("a");
            let db = fixture.0.join(".tessbit/tessbit.db");
            fs::create_dir(db.parent().unwrap()).unwrap();
            let mut conn = SqliteConnectOptions::new()
                .filename(&db)
                .create_if_missing(true)
                .foreign_keys(true)
                .connect()
                .await
                .unwrap();
            for sql in [
                include_str!("store/001_scope.sql"),
                include_str!("store/002_filters.sql"),
                include_str!("store/003_usage.sql"),
                include_str!("store/004_measurement.sql"),
                include_str!("store/005_project.sql"),
                include_str!("store/006_memory_space.sql"),
                include_str!("store/007_local_session.sql"),
            ] {
                raw_sql(sql).execute(&mut conn).await.unwrap();
            }
            query("INSERT INTO scope VALUES (?)")
                .bind(ws.scope_id())
                .execute(&mut conn)
                .await
                .unwrap();
            query("INSERT INTO local_session VALUES (42, ?, 'synthetic-agent', 'synthetic-id')")
                .bind(ws.scope_id())
                .execute(&mut conn)
                .await
                .unwrap();
            assert!(ws.set_bit_enabled("compression.logs", false).await.is_err());
            let version: i64 = query_scalar("PRAGMA user_version")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(version, 7);
            ws.init().await.unwrap();
            let version: i64 = query_scalar("PRAGMA user_version")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(version, 11);
            let session: (i64, String, String, String) = sqlx_core::query_as::query_as(
                "SELECT id, scope_id, agent, external_id FROM local_session",
            )
            .fetch_one(&mut conn)
            .await
            .unwrap();
            assert_eq!(
                session,
                (
                    42,
                    ws.scope_id().into(),
                    "synthetic-agent".into(),
                    "synthetic-id".into()
                )
            );
            assert_eq!(ws.bit_policy().await.unwrap(), BitPolicy::default());
            let rows: i64 = query_scalar("SELECT count(*) FROM bit_policy_disabled")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(rows, 0);
            for (scope, name) in [(ws.scope_id(), "unknown"), ("unknown", "compression.logs")] {
                assert!(
                    query("INSERT INTO bit_policy_disabled VALUES (?, ?)")
                        .bind(scope)
                        .bind(name)
                        .execute(&mut conn)
                        .await
                        .is_err()
                );
            }
            ws.set_bit_enabled("compression.logs", false).await.unwrap();
            ws.init().await.unwrap();
            assert!(
                !ws.bit_policy()
                    .await
                    .unwrap()
                    .is_enabled(Bit::CompressionLogs)
            );
        });
    }

    #[test]
    fn policy_reloads_before_a_warm_cache_can_return_output() {
        futures_executor::block_on(async {
            let fixture = Fixture::new();
            let ws = fixture.workspace("a");
            ws.init().await.unwrap();
            for (mode, bytes) in [
                (Mode::Logs, &b"repeat\nrepeat\n"[..]),
                (Mode::Json, &b"{ \"a\": 1 }\n"[..]),
            ] {
                let bit = Bit::for_mode(mode).unwrap();
                // Populate and hit a synthetic cache keyed by mode and input.
                let mut cached = Vec::new();
                let counts = ws
                    .filter_with_policy(mode, bytes, &mut cached, crate::filter)
                    .await
                    .unwrap();
                assert_ne!(cached, bytes);
                let cache = std::collections::BTreeMap::from([(
                    (mode.name(), bytes.to_vec()),
                    (cached.clone(), counts),
                )]);
                let mut hits = 0;
                let mut output = Vec::new();
                ws.filter_with_policy(mode, bytes, &mut output, |mode, input, out| {
                    let (cached, counts) = cache.get(&(mode.name(), input.to_vec())).unwrap();
                    hits += 1;
                    out.write_all(cached)?;
                    out.flush()?;
                    Ok(counts.clone())
                })
                .await
                .unwrap();
                assert_eq!(output, cached);
                assert_eq!(hits, 1);
                ws.set_bit_enabled(bit.name(), false).await.unwrap();
                let mut output = Vec::new();
                ws.filter_with_policy(mode, bytes, &mut output, |_, _, _| {
                    panic!("a warm entry must not override current policy")
                })
                .await
                .unwrap();
                assert_eq!(output, bytes);
                ws.set_bit_enabled(bit.name(), true).await.unwrap();
                output.clear();
                ws.filter_with_policy(mode, bytes, &mut output, |mode, input, out| {
                    let (cached, counts) = cache.get(&(mode.name(), input.to_vec())).unwrap();
                    hits += 1;
                    out.write_all(cached)?;
                    out.flush()?;
                    Ok(counts.clone())
                })
                .await
                .unwrap();
                assert_eq!(output, cached);
                assert_eq!(hits, 2);
            }
        });
    }
}
