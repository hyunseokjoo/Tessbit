use crate::sandbox::{TempDir, isolated, tessbit};
use futures_executor::block_on;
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
    path::{Path, PathBuf},
    process::{Child, Output, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
struct WorkspaceIds {
    project_id: String,
    scope_id: String,
}

struct Project(TempDir);
impl Project {
    fn new() -> Self {
        let temp = std::env::var_os("TESSBIT_IDENTITY_TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let home = TempDir::new_in(&temp);
        for name in ["a/sub", "b"] {
            fs::create_dir_all(home.join(name)).unwrap();
        }
        for name in ["a", "b"] {
            let out = isolated("git", &home)
                .args(["init", "--quiet"])
                .current_dir(home.join(name))
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        Self(home)
    }
    fn call(&self, dir: &str, args: &[&str], data: &str) -> Output {
        let mut child = tessbit(&self.0)
            .args(args)
            .current_dir(self.0.join(dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(data.as_bytes())
            .unwrap();
        bounded_output(child, Duration::from_secs(5))
    }
    fn ok(&self, dir: &str, args: &[&str], data: &str) -> String {
        let out = self.call(dir, args, data);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn git(&self, dir: impl AsRef<Path>, args: &[&str]) {
        let out = isolated("git", &self.0)
            .args(args)
            .current_dir(self.0.join(dir))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    fn identity(&self, dir: impl AsRef<Path>) -> WorkspaceIds {
        let ws = tessbit::Workspace::new(&self.0.join(dir), &self.0).unwrap();
        WorkspaceIds {
            project_id: ws.project_id().to_owned(),
            scope_id: ws.scope_id().to_owned(),
        }
    }

    fn with_linked_worktree() -> Self {
        let p = Self::new();
        p.git(
            "a",
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "initial",
            ],
        );
        p.git(
            "a",
            &["worktree", "add", "--quiet", "-b", "linked", "../linked"],
        );
        fs::create_dir(p.0.join("linked/sub")).unwrap();
        p
    }
}
fn run_with_isolated_git_env(module: &str, name: &str, run: impl FnOnce()) {
    let name = crate::child::exact(module, name);
    if std::env::var("TESSBIT_IDENTITY_TEST").as_deref() == Ok(name.as_str()) {
        run();
        return;
    }
    let p = Project::new();
    let child = isolated(std::env::current_exe().unwrap(), &p.0)
        .args(["--exact", &name, "--nocapture"])
        .env("TESSBIT_IDENTITY_TEST", &name)
        .env("TESSBIT_IDENTITY_TEMP", &*p.0)
        .env("GIT_DIR", p.0.join("a/.git"))
        .env("GIT_COMMON_DIR", p.0.join("b/.git"))
        .env("GIT_WORK_TREE", p.0.join("a"))
        .env("GIT_CEILING_DIRECTORIES", "/")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.bare")
        .env("GIT_CONFIG_VALUE_0", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = bounded_output(child, Duration::from_secs(15));
    crate::child::assert_ran_one(&out);
}

fn bounded_output(mut child: Child, timeout: Duration) -> Output {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let out = child.wait_with_output().unwrap();
            panic!("child exceeded {timeout:?} and was killed: {out:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Project {
    fn stats(&self, dir: &str) -> serde_json::Value {
        serde_json::from_str(&self.ok(dir, &["stats", "--json"], "")).unwrap()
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

#[path = "workspace/identity.rs"]
mod identity;
#[path = "workspace/measurements.rs"]
mod measurements;
#[path = "workspace/usage_import.rs"]
mod usage_import;
