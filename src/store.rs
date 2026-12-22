mod filters;
mod gateway;
mod git_root;
mod memory;
mod original;
mod policy;
mod recall;
mod repeat;
mod sessions;
mod usage;

use crate::Result;
pub use original::{REFERENCE_PLACEHOLDER, restore_hint};
pub use repeat::MAX_LABEL;
use sha2::{Digest, Sha256};
use sqlx_core::{
    connection::{ConnectOptions, Connection},
    query::query,
    query_scalar::query_scalar,
    raw_sql::raw_sql,
};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

const MIGRATIONS: &[&str] = &[
    include_str!("store/001_scope.sql"),
    include_str!("store/002_filters.sql"),
    include_str!("store/003_usage.sql"),
    include_str!("store/004_measurement.sql"),
    include_str!("store/005_project.sql"),
    include_str!("store/006_memory_space.sql"),
    include_str!("store/007_local_session.sql"),
    include_str!("store/008_memory_note.sql"),
    include_str!("store/009_stored_original.sql"),
    include_str!("store/010_bit_policy.sql"),
    include_str!("store/011_gateway_request.sql"),
    include_str!("store/012_gateway_first_text.sql"),
    include_str!("store/013_memory_search.sql"),
    include_str!("store/014_memory_pin.sql"),
    include_str!("store/015_memory_delivery.sql"),
    include_str!("store/016_scope_initialized.sql"),
    include_str!("store/017_session_repeat.sql"),
];

pub struct Workspace {
    cwd: PathBuf,
    worktree: OnceLock<Option<PathBuf>>,
    scope: OnceLock<String>,
    project: OnceLock<(String, bool)>,
    db: PathBuf,
}

impl Workspace {
    pub fn new(cwd: &Path, home: &Path) -> Result<Self> {
        if !home.is_absolute() {
            return Err("home must be an absolute path".into());
        }
        Ok(Self {
            cwd: cwd.canonicalize()?,
            worktree: OnceLock::new(),
            scope: OnceLock::new(),
            project: OnceLock::new(),
            db: home.join(".tessbit/tessbit.db"),
        })
    }

    fn scope_root(&self) -> &Path {
        self.worktree
            .get_or_init(|| git_root::worktree_root(&self.cwd))
            .as_deref()
            .unwrap_or(&self.cwd)
    }

    pub fn scope_id(&self) -> &str {
        self.scope.get_or_init(|| hash_path(b"", self.scope_root()))
    }

    pub fn project_id(&self) -> &str {
        &self.project().0
    }

    fn project(&self) -> &(String, bool) {
        self.project.get_or_init(|| {
            let scope_root = self.scope_root();
            let worktree = self.worktree.get().unwrap().as_deref();
            let common_dir = worktree.and_then(git_root::verified_common_dir);
            let verified =
                common_dir.is_some() || (worktree.is_none() && git_root::outside_git(&self.cwd));
            let id = match common_dir {
                Some(dir) => hash_path(b"tessbit:project:git\0", &dir),
                None => hash_path(b"tessbit:project:directory\0", scope_root),
            };
            (id, verified)
        })
    }

    async fn connect(&self) -> Result<SqliteConnection> {
        self.connect_waiting(Duration::from_secs(5)).await
    }

    async fn connect_waiting(&self, busy: Duration) -> Result<SqliteConnection> {
        let conn = SqliteConnectOptions::new()
            .filename(&self.db)
            .foreign_keys(true)
            .busy_timeout(busy)
            .connect()
            .await?;
        Ok(conn)
    }

    pub async fn init(&self) -> Result<()> {
        self.register(true).await
    }

    async fn register(&self, initialize: bool) -> Result<()> {
        self.create_db_file()?;
        let mut conn = self.connect().await?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        migrate(&mut tx).await?;
        self.bind_project(&mut tx).await?;
        if initialize {
            query("UPDATE scope SET initialized = 1 WHERE id = ?")
                .bind(self.scope_id())
                .execute(&mut *tx)
                .await?;
            self.ensure_default_memory_space(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    fn create_db_file(&self) -> Result<()> {
        let mut dir = fs::DirBuilder::new();
        let mut file = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            dir.mode(0o700);
            file.mode(0o600);
        }
        dir.recursive(true).create(self.db.parent().unwrap())?;
        file.write(true)
            .create(true)
            .truncate(false)
            .open(&self.db)?;
        Ok(())
    }

    async fn bind_project(&self, conn: &mut SqliteConnection) -> Result<()> {
        query("INSERT INTO scope(id, initialized) VALUES (?, 0) ON CONFLICT(id) DO NOTHING")
            .bind(self.scope_id())
            .execute(&mut *conn)
            .await?;
        let Some(project) = self.verified_project() else {
            return Ok(());
        };
        query("INSERT INTO project(id) VALUES (?) ON CONFLICT(id) DO NOTHING")
            .bind(project)
            .execute(&mut *conn)
            .await?;
        query(
            "INSERT INTO scope_project(scope_id, project_id) VALUES (?, ?)
             ON CONFLICT(scope_id) DO UPDATE SET project_id = excluded.project_id
             WHERE NOT (SELECT initialized FROM scope WHERE id = excluded.scope_id)",
        )
        .bind(self.scope_id())
        .bind(project)
        .execute(&mut *conn)
        .await?;
        let stored: String =
            query_scalar("SELECT project_id FROM scope_project WHERE scope_id = ?")
                .bind(self.scope_id())
                .fetch_one(&mut *conn)
                .await?;
        if stored != project {
            return Err("scope already belongs to another project".into());
        }
        Ok(())
    }

    async fn ensure_default_memory_space(&self, conn: &mut SqliteConnection) -> Result<()> {
        let Some(project) = self.verified_project() else {
            return Ok(());
        };
        query(
            "INSERT INTO memory_space(project_id, name) VALUES (?, 'default')
             ON CONFLICT(project_id, name) DO NOTHING",
        )
        .bind(project)
        .execute(&mut *conn)
        .await?;
        query(
            "INSERT INTO scope_memory_space(scope_id, project_id, space_id)
             SELECT ?, project_id, id FROM memory_space
             WHERE project_id = ? AND name = 'default'
             ON CONFLICT(scope_id) DO NOTHING",
        )
        .bind(self.scope_id())
        .bind(project)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    pub(crate) async fn existing(&self) -> Result<Option<SqliteConnection>> {
        self.existing_waiting(Duration::from_secs(5)).await
    }

    pub(crate) async fn existing_waiting(
        &self,
        busy: Duration,
    ) -> Result<Option<SqliteConnection>> {
        let Some(mut conn) = self.database(busy).await? else {
            return Ok(None);
        };
        let initialized: bool =
            query_scalar("SELECT EXISTS(SELECT 1 FROM scope WHERE id = ? AND initialized)")
                .bind(self.scope_id())
                .fetch_one(&mut conn)
                .await?;
        Ok(initialized.then_some(conn))
    }

    async fn database(&self, busy: Duration) -> Result<Option<SqliteConnection>> {
        if !self.db.try_exists()? {
            return Ok(None);
        }
        let mut conn = self.connect_waiting(busy).await?;
        if version(&mut conn).await? != MIGRATIONS.len() {
            return Err("run tessbit init to upgrade the database".into());
        }
        Ok(Some(conn))
    }

    async fn statistics(&self) -> Result<Option<SqliteConnection>> {
        let Some(mut conn) = self.database(Duration::from_secs(5)).await? else {
            return Ok(None);
        };
        let registered: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM scope WHERE id = ?)")
            .bind(self.scope_id())
            .fetch_one(&mut conn)
            .await?;
        if !registered {
            self.register(false).await?;
        }
        Ok(Some(conn))
    }

    fn verified_project(&self) -> Option<&str> {
        let (id, verified) = self.project();
        verified.then_some(id.as_str())
    }

    pub async fn initialized(&self) -> Result<bool> {
        Ok(self.existing().await?.is_some())
    }
}

fn hash_path(namespace: &[u8], path: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(namespace);
    hash.update(path.as_os_str().as_encoded_bytes());
    format!("{:x}", hash.finalize())
}

async fn migrate(conn: &mut SqliteConnection) -> Result<()> {
    let current = version(conn).await?;
    for sql in &MIGRATIONS[current..] {
        raw_sql(*sql).execute(&mut *conn).await?;
    }
    Ok(())
}

async fn version(conn: &mut SqliteConnection) -> Result<usize> {
    let value: i64 = query_scalar("PRAGMA user_version").fetch_one(conn).await?;
    if !(0..=MIGRATIONS.len() as i64).contains(&value) {
        return Err("unsupported Tessbit database version".into());
    }
    Ok(value as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_schema_is_untouched() {
        futures_executor::block_on(async {
            let dir = std::env::temp_dir().join(format!("tessbit-future-{}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            let workspace = Workspace::new(&dir, &dir).unwrap();
            workspace.init().await.unwrap();
            let mut conn = workspace.connect().await.unwrap();
            query("PRAGMA user_version = 99")
                .execute(&mut conn)
                .await
                .unwrap();
            assert!(workspace.init().await.is_err());
            let v: i64 = query_scalar("PRAGMA user_version")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(v, 99);
            conn.close().await.unwrap();
            fs::remove_dir_all(dir).unwrap();
        });
    }

    async fn v3_home(name: &str) -> (PathBuf, Workspace, SqliteConnection) {
        let home = std::env::temp_dir().join(format!("tessbit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".tessbit")).unwrap();
        fs::File::create(home.join(".tessbit/tessbit.db")).unwrap();
        let ws = Workspace::new(&home, &home).unwrap();
        let mut conn = ws.connect().await.unwrap();
        for sql in &MIGRATIONS[..3] {
            raw_sql(*sql).execute(&mut conn).await.unwrap();
        }
        for sql in [
            "INSERT INTO scope VALUES (?1)",
            "INSERT INTO filter_event VALUES (?1, 1700000000, 'logs', 100, 40)",
            "INSERT INTO filter_event VALUES (?1, 1700000000, 'logs', 100, 40)",
            "INSERT INTO usage VALUES (?1, 'resp_1', 1700000000, 'openai', 'm', 10, 2, 5)",
        ] {
            query(sql)
                .bind(ws.scope_id())
                .execute(&mut conn)
                .await
                .unwrap();
        }
        (home, ws, conn)
    }

    async fn snapshot(conn: &mut SqliteConnection) -> (Vec<i64>, i64, i64, String, i64) {
        let ids = query_scalar("SELECT id FROM filter_event ORDER BY id")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
        let (input, output): (i64, i64) = sqlx_core::query_as::query_as(
            "SELECT sum(input_bytes), sum(output_bytes) FROM filter_event",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        let usage = query_scalar(
            "SELECT group_concat(response_id||provider||model||input_tokens||cached_tokens||output_tokens) FROM usage",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        let measured = query_scalar("SELECT count(*) FROM token_measurement")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        (ids, input, output, usage, measured)
    }

    #[test]
    fn v3_calls_get_distinct_ids_that_survive_reinit() {
        futures_executor::block_on(async {
            let (home, ws, mut conn) = v3_home("v4-ids").await;
            ws.init().await.unwrap();
            let first = snapshot(&mut conn).await;
            assert_eq!(first.0.len(), 2);
            assert_ne!(first.0[0], first.0[1]);
            assert_eq!((first.1, first.2), (200, 80));
            assert_eq!(first.3, "resp_1openaim1025");
            assert_eq!(first.4, 0, "past calls stay unmeasured");

            ws.init().await.unwrap();
            assert_eq!(snapshot(&mut conn).await, first);

            let max = *first.0.last().unwrap();
            query("DELETE FROM filter_event WHERE id = ?")
                .bind(max)
                .execute(&mut conn)
                .await
                .unwrap();
            let mode = crate::Mode::Pass;
            let filtered = crate::filter(mode, &b"abc"[..], std::io::sink()).unwrap();
            ws.record(mode, filtered).await.unwrap();
            let next: i64 = query_scalar("SELECT max(id) FROM filter_event")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert!(next > max);
            conn.close().await.unwrap();
            fs::remove_dir_all(home).unwrap();
        });
    }

    #[test]
    fn measurement_links_once_within_the_call_scope() {
        futures_executor::block_on(async {
            let (home, ws, mut conn) = v3_home("v4-links").await;
            ws.init().await.unwrap();
            let other = home.join("other");
            fs::create_dir(&other).unwrap();
            Workspace::new(&other, &home).unwrap().init().await.unwrap();
            let other_scope = Workspace::new(&other, &home).unwrap().scope_id().to_owned();
            let call: i64 = query_scalar("SELECT min(id) FROM filter_event")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            let link = |scope: &str, tokens: Option<(i64, i64)>, unmeasured: Option<&str>| {
                query(
                    "INSERT INTO token_measurement VALUES (?, ?, 'o200k_base', 'tiktoken-rs 0.12.1', ?, ?, ?)",
                )
                .bind(scope.to_owned())
                .bind(call)
                .bind(tokens.map(|t| t.0))
                .bind(tokens.map(|t| t.1))
                .bind(unmeasured.map(str::to_owned))
            };
            assert!(
                link(ws.scope_id(), None, None)
                    .execute(&mut conn)
                    .await
                    .is_err()
            );
            assert!(
                link(ws.scope_id(), Some((9, 4)), Some("x"))
                    .execute(&mut conn)
                    .await
                    .is_err()
            );
            assert!(
                link(&other_scope, Some((9, 4)), None)
                    .execute(&mut conn)
                    .await
                    .is_err()
            );
            link(ws.scope_id(), Some((9, 4)), None)
                .execute(&mut conn)
                .await
                .unwrap();
            assert!(
                link(ws.scope_id(), None, Some("tokenizer unavailable"))
                    .execute(&mut conn)
                    .await
                    .is_err()
            );
            query(
                "INSERT INTO token_measurement(scope_id, call_id, unmeasured)
                 SELECT ?, max(id), 'tokenizer unavailable' FROM filter_event",
            )
            .bind(ws.scope_id())
            .execute(&mut conn)
            .await
            .unwrap();
            let rows: i64 = query_scalar("SELECT count(*) FROM token_measurement")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(rows, 2);
            conn.close().await.unwrap();
            fs::remove_dir_all(home).unwrap();
        });
    }

    #[test]
    fn failed_migration_keeps_v3() {
        futures_executor::block_on(async {
            let (home, ws, mut conn) = v3_home("v4-fail").await;
            raw_sql("CREATE TABLE token_measurement(x)")
                .execute(&mut conn)
                .await
                .unwrap();
            assert!(ws.init().await.is_err());
            assert_eq!(version(&mut conn).await.unwrap(), 3);
            let rows: i64 = query_scalar("SELECT count(*) FROM filter_event")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(rows, 2);
            assert!(
                query("SELECT id FROM filter_event")
                    .fetch_all(&mut conn)
                    .await
                    .is_err()
            );
            assert!(
                ws.initialized().await.is_err(),
                "commands still ask for init"
            );
            conn.close().await.unwrap();
            fs::remove_dir_all(home).unwrap();
        });
    }
}
