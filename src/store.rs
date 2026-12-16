mod filters;
mod usage;
use crate::Result;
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
    time::Duration,
};

const MIGRATIONS: &[&str] = &[
    include_str!("store/001_scope.sql"),
    include_str!("store/002_filters.sql"),
    include_str!("store/003_usage.sql"),
];

pub struct Workspace {
    scope: String,
    db: PathBuf,
}

impl Workspace {
    pub fn new(cwd: &Path, home: &Path) -> Result<Self> {
        if !home.is_absolute() {
            return Err("home must be an absolute path".into());
        }
        let cwd = cwd.canonicalize()?;
        let mut root = cwd.as_path();
        for dir in cwd.ancestors() {
            // Linked worktrees use a .git file, regular checkouts a directory.
            if dir.join(".git").try_exists()? {
                root = dir;
                break;
            }
        }
        let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
        Ok(Self {
            scope: format!("{digest:x}"),
            db: home.join(".tessbit/tessbit.db"),
        })
    }

    pub fn scope_id(&self) -> &str {
        &self.scope
    }

    async fn connect(&self) -> Result<SqliteConnection> {
        let conn = SqliteConnectOptions::new()
            .filename(&self.db)
            .foreign_keys(true)
            .busy_timeout(Duration::from_millis(250))
            .connect()
            .await?;
        Ok(conn)
    }

    pub async fn init(&self) -> Result<()> {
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

        let mut conn = self.connect().await?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        let current = version(&mut tx).await?;
        for sql in &MIGRATIONS[current..] {
            raw_sql(*sql).execute(&mut *tx).await?;
        }
        query("INSERT INTO scope(id) VALUES (?) ON CONFLICT(id) DO NOTHING")
            .bind(&self.scope)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn existing(&self) -> Result<Option<SqliteConnection>> {
        if !self.db.try_exists()? {
            return Ok(None);
        }
        let mut conn = self.connect().await?;
        if version(&mut conn).await? != MIGRATIONS.len() {
            return Err("run tessbit init to upgrade the database".into());
        }
        let registered: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM scope WHERE id = ?)")
            .bind(&self.scope)
            .fetch_one(&mut conn)
            .await?;
        Ok(registered.then_some(conn))
    }

    pub async fn initialized(&self) -> Result<bool> {
        Ok(self.existing().await?.is_some())
    }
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

    #[cfg(unix)]
    #[test]
    fn symlinks_share_scope_and_linked_worktrees_do_not() {
        let dir = std::env::temp_dir().join(format!("tessbit-scope-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join(".git")).unwrap();
        fs::create_dir(dir.join("linked")).unwrap();
        fs::write(dir.join("linked/.git"), "gitdir: ../.git/worktrees/linked").unwrap();
        std::os::unix::fs::symlink(&dir, dir.join("alias")).unwrap();
        let scope = |name: &str| Workspace::new(&dir.join(name), &dir).unwrap().scope;
        assert_eq!(scope(""), scope("alias"));
        assert_ne!(scope(""), scope("linked"));
        fs::remove_dir_all(dir).unwrap();
    }
}
