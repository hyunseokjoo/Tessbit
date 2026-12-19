mod filters;
mod gateway;
mod memory;
mod original;
mod recall;
mod sessions;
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
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
];

/// Git detection spawns subprocesses, so ids are computed on first use.
/// A no-op call (e.g. recording without a database) never pays for it.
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
            .get_or_init(|| worktree_root(&self.cwd))
            .as_deref()
            .unwrap_or(&self.cwd)
    }

    pub fn scope_id(&self) -> &str {
        self.scope.get_or_init(|| hash_path(b"", self.scope_root()))
    }

    pub fn project_id(&self) -> &str {
        &self.project().0
    }

    /// Project id and whether it is trustworthy enough to register.
    fn project(&self) -> &(String, bool) {
        self.project.get_or_init(|| {
            let scope_root = self.scope_root();
            let worktree = self.worktree.get().unwrap().as_deref();
            let common_dir = worktree.and_then(verified_common_dir);
            // A broken Git marker must not pin legacy history to a directory fallback.
            let verified = common_dir.is_some()
                || (worktree.is_none()
                    && !has_git_marker(&self.cwd)
                    && git_output(&self.cwd, &["rev-parse", "--git-dir"]).is_none());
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
            // Concurrent hook processes share this file; a peer's commit on a slow
            // disk can hold the lock well past a few hundred milliseconds.
            .busy_timeout(busy)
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
            .bind(self.scope_id())
            .execute(&mut *tx)
            .await?;
        let (project, verified) = self.project();
        if *verified {
            query("INSERT INTO project(id) VALUES (?) ON CONFLICT(id) DO NOTHING")
                .bind(project)
                .execute(&mut *tx)
                .await?;
            query(
                "INSERT INTO scope_project(scope_id, project_id) VALUES (?, ?)
                 ON CONFLICT(scope_id) DO NOTHING",
            )
            .bind(self.scope_id())
            .bind(project)
            .execute(&mut *tx)
            .await?;
            let stored: String =
                query_scalar("SELECT project_id FROM scope_project WHERE scope_id = ?")
                    .bind(self.scope_id())
                    .fetch_one(&mut *tx)
                    .await?;
            if &stored != project {
                return Err("scope already belongs to another project".into());
            }
            query(
                "INSERT INTO memory_space(project_id, name) VALUES (?, 'default')
                 ON CONFLICT(project_id, name) DO NOTHING",
            )
            .bind(project)
            .execute(&mut *tx)
            .await?;
            query(
                "INSERT INTO scope_memory_space(scope_id, project_id, space_id)
                 SELECT ?, project_id, id FROM memory_space
                 WHERE project_id = ? AND name = 'default'
                 ON CONFLICT(scope_id) DO NOTHING",
            )
            .bind(self.scope_id())
            .bind(project)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn existing(&self) -> Result<Option<SqliteConnection>> {
        self.existing_waiting(Duration::from_secs(5)).await
    }

    /// Like `existing`, but every query on the connection, including the
    /// version check, waits at most `busy` for another writer's lock.
    pub(crate) async fn existing_waiting(
        &self,
        busy: Duration,
    ) -> Result<Option<SqliteConnection>> {
        if !self.db.try_exists()? {
            return Ok(None);
        }
        let mut conn = self.connect_waiting(busy).await?;
        if version(&mut conn).await? != MIGRATIONS.len() {
            return Err("run tessbit init to upgrade the database".into());
        }
        let registered: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM scope WHERE id = ?)")
            .bind(self.scope_id())
            .fetch_one(&mut conn)
            .await?;
        Ok(registered.then_some(conn))
    }

    pub async fn initialized(&self) -> Result<bool> {
        Ok(self.existing().await?.is_some())
    }
}

fn has_git_marker(cwd: &Path) -> bool {
    cwd.ancestors().any(|dir| {
        !matches!(
            dir.join(".git").symlink_metadata(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        )
    })
}

fn hash_path(namespace: &[u8], path: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(namespace);
    hash.update(path.as_os_str().as_encoded_bytes());
    format!("{:x}", hash.finalize())
}

fn git_output(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut git = Command::new("git");
    // Scope belongs to the directory, not a caller's Git environment overrides.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            git.env_remove(name);
        }
    }
    let output = git
        .current_dir(cwd)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// The nearest ancestor holding `.git`, as `git rev-parse --show-cdup` would report it.
/// Plain checkouts and linked worktrees are read from disk, because a git spawn costs
/// more than the rest of a pass-through call; any other layout asks git.
fn worktree_root(cwd: &Path) -> Option<PathBuf> {
    let (root, marker) = cwd.ancestors().find_map(|dir| {
        let marker = dir.join(".git");
        match marker.symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            _ => Some((dir, marker)),
        }
    })?;
    match plain_git_dir(&marker) {
        // Inside the repository's own .git directory Git reports no work tree.
        Some(git_dir) if !cwd.starts_with(&git_dir) => Some(root.to_path_buf()),
        _ => git_worktree_root(cwd),
    }
}

/// The git dir of an ordinary checkout or linked worktree marker, or `None` when its
/// layout needs Git's own rules.
// ponytail: config-driven layouts (core.worktree, core.bare, includes) are delegated to
// git. The disk path does not apply safe.directory, so a repository owned by another
// user resolves here where git would refuse it.
fn plain_git_dir(marker: &Path) -> Option<PathBuf> {
    let kind = marker.symlink_metadata().ok()?.file_type();
    let git_dir = if kind.is_dir() {
        marker.to_path_buf()
    } else if kind.is_file() {
        let text = fs::read_to_string(marker).ok()?;
        let path = text.strip_prefix("gitdir: ")?.strip_suffix('\n')?;
        marker.parent()?.join(path).canonicalize().ok()?
    } else {
        return None;
    };
    let common_dir = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => git_dir.join(text.strip_suffix('\n')?).canonicalize().ok()?,
        Err(_) => git_dir.clone(),
    };
    let config = fs::read_to_string(common_dir.join("config")).ok()?;
    let plain = git_dir.join("HEAD").is_file()
        && common_dir.join("objects").is_dir()
        && !config.lines().any(changes_layout)
        && !git_dir.join("config.worktree").exists();
    plain.then_some(git_dir)
}

/// Whether a config line can move the work tree away from the `.git` parent.
/// Keys are matched by name, so branch names containing "worktree" stay plain.
fn changes_layout(line: &str) -> bool {
    let line = line.trim().to_ascii_lowercase();
    if line.starts_with("[include") {
        return true;
    }
    if line.starts_with(['[', '#', ';']) || line.is_empty() {
        return false;
    }
    let (key, value) = line.split_once('=').unwrap_or((&line, "true"));
    match key.trim() {
        "worktree" | "worktreeconfig" => true,
        "bare" => !matches!(value.trim(), "false" | "no" | "off" | "0"),
        _ => false,
    }
}

fn git_worktree_root(cwd: &Path) -> Option<PathBuf> {
    let output = git_output(cwd, &["rev-parse", "--is-inside-work-tree", "--show-cdup"])?;
    // --show-cdup contains only ../ components, so no OS path decoding is needed.
    let mut lines = std::str::from_utf8(&output).ok()?.lines();
    if lines.next()? != "true" {
        return None;
    }
    let path_to_root = lines.next()?;
    let root = cwd.join(path_to_root).canonicalize().ok()?;
    for dir in cwd.ancestors() {
        if dir == root {
            return Some(root);
        }
        match dir.join(".git").symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
    }
    None
}

fn verified_common_dir(root: &Path) -> Option<PathBuf> {
    let marker = root.join(".git");
    let kind = marker.symlink_metadata().ok()?.file_type();
    let git_dir = git_directory(root, "--git-dir")?;
    let common_dir = git_directory(root, "--git-common-dir")?;

    let verified = if kind.is_dir() {
        git_dir == common_dir && marker.canonicalize().ok()? == git_dir
    } else if !kind.is_file() {
        return None;
    } else if git_dir == common_dir {
        configured_worktree_root(root, &git_dir)? == root
    } else {
        registered_worktree_root(&common_dir, &git_dir)? == root
    };
    verified.then_some(common_dir)
}

fn git_directory(root: &Path, option: &str) -> Option<PathBuf> {
    let output = git_output(root, &["rev-parse", "--path-format=absolute", option])?;
    parse_git_path(&output)?.canonicalize().ok()
}

fn configured_worktree_root(root: &Path, git_dir: &Path) -> Option<PathBuf> {
    let output = git_output(
        root,
        &[
            "config",
            "--local",
            "--no-includes",
            "--get",
            "core.worktree",
        ],
    )?;
    let configured_path = parse_git_path(&output)?;
    git_dir.join(configured_path).canonicalize().ok()
}

fn registered_worktree_root(common_dir: &Path, git_dir: &Path) -> Option<PathBuf> {
    let registry = common_dir.join("worktrees").canonicalize().ok()?;
    if git_dir.parent()? != registry {
        return None;
    }

    let backlink = read_backlink(&git_dir.join("gitdir"))?;
    let marker = git_dir.join(parse_git_path(&backlink)?);
    if marker.file_name()? != ".git" || !marker.symlink_metadata().ok()?.is_file() {
        return None;
    }
    marker.parent()?.canonicalize().ok()
}

fn parse_git_path(bytes: &[u8]) -> Option<PathBuf> {
    let bytes = bytes.strip_suffix(b"\n")?;
    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        Some(PathBuf::from(OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        Some(PathBuf::from(std::str::from_utf8(bytes).ok()?))
    }
}

fn read_backlink(path: &Path) -> Option<Vec<u8>> {
    const MAX_BYTES: u64 = 64 * 1024;
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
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
    fn disk_worktree_root_matches_git_for_checkouts_worktrees_and_fallbacks() {
        let root = std::env::temp_dir().join(format!("tessbit-root-oracle-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let git = |dir: &str, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(root.join(dir))
                .args(["-c", "user.name=T", "-c", "user.email=t@example.test"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        for dir in ["main/sub", "plain", "bare.git"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        git("main", &["init", "--quiet"]);
        git(
            "main",
            &["commit", "--quiet", "--allow-empty", "-m", "init"],
        );
        git(
            "main",
            &["worktree", "add", "--quiet", "-b", "linked", "../linked"],
        );
        fs::create_dir(root.join("linked/sub")).unwrap();
        git("bare.git", &["init", "--quiet", "--bare"]);
        git("main", &["branch", "my-worktree-branch"]);
        git(
            "main",
            &["config", "branch.my-worktree-branch.remote", "origin"],
        );
        let cases = [
            ("main", Some("main")),
            ("main/sub", Some("main")),
            ("linked", Some("linked")),
            ("linked/sub", Some("linked")),
            ("main/.git", None),
            ("main/.git/worktrees/linked", None),
            ("bare.git", None),
            ("plain", None),
        ];
        for (dir, expected) in cases {
            let cwd = root.join(dir).canonicalize().unwrap();
            let disk = worktree_root(&cwd);
            assert_eq!(disk, git_worktree_root(&cwd), "{dir}");
            assert_eq!(disk, expected.map(|e| root.join(e)), "{dir}");
        }
        for marker in ["main/.git", "linked/.git"] {
            assert!(
                plain_git_dir(&root.join(marker)).is_some(),
                "{marker} uses git"
            );
        }
        for line in [
            "bare=true",
            "\tbare = yes",
            "bare",
            "worktree = ../x",
            "[includeIf \"gitdir:x\"]",
        ] {
            assert!(changes_layout(line), "{line}");
        }
        for line in [
            "bare = false",
            "[branch \"worktree\"]",
            "remote = worktree",
            "# worktree",
        ] {
            assert!(!changes_layout(line), "{line}");
        }
        git("main", &["config", "core.bare", "true"]);
        assert!(plain_git_dir(&root.join("main/.git")).is_none());
        let cwd = root.join("main/sub");
        assert_eq!(worktree_root(&cwd), git_worktree_root(&cwd));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn read_backlink_accepts_64_kib_and_rejects_one_byte_more() {
        let dir = std::env::temp_dir().join(format!("tessbit-backlink-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("gitdir");
        fs::write(&path, vec![b'x'; 64 * 1024]).unwrap();
        assert_eq!(read_backlink(&path).map(|b| b.len()), Some(64 * 1024));
        fs::write(&path, vec![b'x'; 64 * 1024 + 1]).unwrap();
        assert_eq!(read_backlink(&path), None);
        fs::remove_dir_all(&dir).unwrap();
    }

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
