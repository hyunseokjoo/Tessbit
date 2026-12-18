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
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
struct WorkspaceIds {
    project_id: String,
    scope_id: String,
}

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let temp = std::env::var_os("TESSBIT_IDENTITY_TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let home = temp.join(format!(
            "tb-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&home).unwrap();
        for name in ["a/sub", "b"] {
            fs::create_dir_all(home.join(name)).unwrap();
        }
        for name in ["a", "b"] {
            let out = Command::new("git")
                .args(["init", "--quiet"])
                .env_clear()
                .env("HOME", &home)
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .current_dir(home.join(name))
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        Self(home)
    }
    fn call(&self, dir: &str, args: &[&str], data: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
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
        let out = Command::new("git")
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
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
impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn run_with_isolated_git_env(name: &str, run: impl FnOnce()) {
    if std::env::var("TESSBIT_IDENTITY_TEST").as_deref() == Ok(name) {
        run();
        return;
    }
    let p = Project::new();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env_clear()
        .env("HOME", &p.0)
        .env("USERPROFILE", &p.0)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("TESSBIT_IDENTITY_TEST", name)
        .env("TESSBIT_IDENTITY_TEMP", &p.0)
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
    assert!(out.status.success(), "{out:?}");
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

#[cfg(unix)]
fn fifo_backlink(p: &Project) {
    let backlink = p.0.join("a/.git/worktrees/linked/gitdir");
    fs::remove_file(&backlink).unwrap();
    let out = Command::new("mkfifo")
        .arg(backlink)
        .env_clear()
        .env("HOME", &p.0)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[cfg(unix)]
#[test]
fn project_id_rejects_symlink_laundered_backlink() {
    run_with_isolated_git_env("project_id_rejects_symlink_laundered_backlink", || {
        let p = Project::with_linked_worktree();
        fs::create_dir(p.0.join("fake")).unwrap();
        let marker = p.0.join("linked/.git");
        fs::copy(&marker, p.0.join("fake/.git")).unwrap();
        let root = p.identity("a");
        let fake = p.identity("fake");
        std::os::unix::fs::symlink(p.0.join("linked"), p.0.join("linked-alias")).unwrap();
        assert_eq!(p.identity("linked"), p.identity("linked-alias/sub"));
        assert_ne!(root.project_id, fake.project_id);
        fs::remove_file(&marker).unwrap();
        std::os::unix::fs::symlink("../fake/.git", &marker).unwrap();
        assert_eq!(
            fake,
            p.identity("fake"),
            "a final symlink cannot prove linkage"
        );
        assert_ne!(root.project_id, p.identity("linked").project_id);
        std::os::unix::fs::symlink(p.0.join("a"), p.0.join("alias")).unwrap();
        assert_eq!(root, p.identity("alias/sub"), "root aliases remain valid");
    });
}

#[cfg(unix)]
#[test]
fn project_id_rejects_fifo_backlink() {
    run_with_isolated_git_env("project_id_rejects_fifo_backlink", || {
        let p = Project::with_linked_worktree();
        let original = p.identity("linked");
        fifo_backlink(&p);
        let isolated = p.identity("linked");
        assert_ne!(original.project_id, isolated.project_id);
        assert_eq!(original.scope_id, isolated.scope_id);
    });
}

#[cfg(unix)]
#[test]
fn status_rejects_fifo_backlink() {
    run_with_isolated_git_env("status_rejects_fifo_backlink", || {
        let p = Project::with_linked_worktree();
        let original = p.ok("linked", &["status"], "");
        fifo_backlink(&p);
        assert_eq!(original, p.ok("linked", &["status"], ""));
    });
}

#[test]
fn nested_empty_git_does_not_read_or_write_outer_records() {
    let p = Project::with_linked_worktree();
    let filter = ["filter", "--mode", "pass"];
    let import = ["usage", "import"];
    let response = r#"{"id":"r1","usage":{"input_tokens":10}}"#;
    for tree in ["a", "linked"] {
        let inner = format!("{tree}/empty");
        let sub = format!("{inner}/sub");
        fs::create_dir_all(p.0.join(&inner).join(".git")).unwrap();
        fs::create_dir(p.0.join(&sub)).unwrap();

        p.ok(tree, &["init"], "");
        p.ok(tree, &filter, "outer");
        p.ok(tree, &import, response);
        let outer = p.stats(tree);
        for dir in [&inner, &sub] {
            assert!(p.ok(dir, &["status"], "").contains("Initialized: false"));
            assert_eq!(p.stats(dir)["total"]["calls"], 0);
            assert_eq!(p.stats(dir)["usage"], serde_json::json!([]));
            p.ok(dir, &filter, "unregistered");
            p.ok(dir, &["init"], "");
            assert_eq!(p.ok(dir, &import, response), "Imported\n");
            p.ok(dir, &filter, "own");
            assert_eq!(p.stats(dir)["total"]["calls"], 1);
        }
        assert_eq!(p.stats(tree), outer);
        assert_eq!(p.stats(&format!("{tree}/sub")), outer);
    }
}

#[test]
fn project_id_isolates_nested_empty_git() {
    run_with_isolated_git_env("project_id_isolates_nested_empty_git", || {
        let p = Project::with_linked_worktree();
        for tree in ["a", "linked"] {
            let original = p.identity(tree);
            fs::create_dir_all(p.0.join(tree).join("empty/.git")).unwrap();
            fs::create_dir(p.0.join(tree).join("empty/sub")).unwrap();
            let empty = p.identity(Path::new(tree).join("empty"));
            let nested = p.identity(Path::new(tree).join("empty/sub"));
            assert_ne!(original.project_id, empty.project_id);
            assert_ne!(original.project_id, nested.project_id);
            assert_ne!(
                empty.project_id, nested.project_id,
                "unverified paths use their own directory"
            );
            assert_ne!(original.scope_id, empty.scope_id);
            assert_ne!(original.scope_id, nested.scope_id);
            assert_ne!(empty.scope_id, nested.scope_id);
            assert_eq!(original, p.identity(Path::new(tree).join("sub")));
        }
    });
}

#[test]
fn project_id_rejects_malformed_or_oversized_backlinks() {
    run_with_isolated_git_env(
        "project_id_rejects_malformed_or_oversized_backlinks",
        || {
            let p = Project::with_linked_worktree();
            let original = p.identity("linked");
            let backlink = p.0.join("a/.git/worktrees/linked/gitdir");
            let valid = fs::read(&backlink).unwrap();
            let other = p.0.join("linked/not-git");
            fs::copy(p.0.join("linked/.git"), &other).unwrap();
            let wrong_name = format!("{}\n", other.display()).into_bytes();
            let wrong_parent = format!("{}\n", p.0.join("b/.git").display()).into_bytes();
            for invalid in [
                vec![],
                b"missing\n".to_vec(),
                vec![b'x'; 64 * 1024 + 1],
                wrong_name,
                wrong_parent,
            ] {
                fs::write(&backlink, invalid).unwrap();
                let isolated = p.identity("linked");
                assert_ne!(original.project_id, isolated.project_id);
                assert_eq!(original.scope_id, isolated.scope_id);
            }
            fs::remove_file(&backlink).unwrap();
            fs::create_dir(&backlink).unwrap();
            assert_ne!(original.project_id, p.identity("linked").project_id);
            fs::remove_dir(&backlink).unwrap();
            #[cfg(unix)]
            {
                let copy = backlink.with_file_name("gitdir-copy");
                fs::write(&copy, &valid).unwrap();
                std::os::unix::fs::symlink(&copy, &backlink).unwrap();
                assert_ne!(original.project_id, p.identity("linked").project_id);
                fs::remove_file(&backlink).unwrap();
            }
            fs::write(&backlink, valid).unwrap();
            assert_eq!(original, p.identity("linked"));
        },
    );
}

#[test]
fn init_is_scoped_and_repeatable() {
    let p = Project::new();
    assert!(p.ok("a", &["status"], "").contains("Initialized: false"));
    assert!(!p.0.join(".tessbit").exists());
    let init = p.ok("a", &["init"], "");
    assert_eq!(init, p.ok("a/sub", &["init"], ""));
    let status = p.ok("a", &["status"], "");
    assert_eq!(status, p.ok("a/sub", &["status"], ""));
    assert!(status.contains("Initialized: true"));
    assert!(!status.contains(p.0.to_str().unwrap()));
    assert!(p.ok("b", &["status"], "").contains("Initialized: false"));
    assert_ne!(init, p.ok("b", &["init"], ""));
}

#[test]
fn project_id_shares_verified_worktrees_without_changing_scope_ids() {
    run_with_isolated_git_env(
        "project_id_shares_verified_worktrees_without_changing_scope_ids",
        || {
            use sha2::{Digest, Sha256};

            let p = Project::with_linked_worktree();
            let root = p.identity("a");
            let linked = p.identity("linked");
            assert_eq!(root, p.identity("a/sub"));
            assert_eq!(linked, p.identity("linked/sub"));
            assert_eq!(root.project_id, linked.project_id);
            assert_ne!(root.scope_id, linked.scope_id);
            for (dir, ids) in [("a", root), ("linked", linked)] {
                let canonical = p.0.join(dir).canonicalize().unwrap();
                let expected_scope = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
                assert_eq!(ids.scope_id, format!("{expected_scope:x}"));
                assert_eq!(ids.project_id.len(), 64);
                assert!(ids.project_id.bytes().all(|c| c.is_ascii_hexdigit()));
                assert!(!ids.project_id.contains(p.0.to_str().unwrap()));
            }
            assert!(!p.0.join(".tessbit").exists(), "resolution is read-only");
        },
    );
}

#[test]
fn submodule_shares_project_with_its_own_linked_tree() {
    run_with_isolated_git_env("submodule_shares_project_with_its_own_linked_tree", || {
        let p = Project::with_linked_worktree();
        p.git(
            "b",
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "--quiet",
                "../a",
                "module",
            ],
        );
        p.git(
            "b/module",
            &["worktree", "add", "--quiet", "-b", "child", "../../child"],
        );
        fs::create_dir(p.0.join("b/module/sub")).unwrap();
        let module = p.identity("b/module");
        let child = p.identity("child");
        assert_eq!(module, p.identity("b/module/sub"));
        assert_eq!(module.project_id, child.project_id);
        assert_ne!(module.scope_id, child.scope_id);
        assert_ne!(module.project_id, p.identity("a").project_id);
        assert_ne!(module.project_id, p.identity("b").project_id);
    });
}

#[test]
fn separate_git_dir_checks_the_main_worktree_backlink() {
    run_with_isolated_git_env("separate_git_dir_checks_the_main_worktree_backlink", || {
        let p = Project::with_linked_worktree();
        p.git(
            "",
            &[
                "clone",
                "--quiet",
                "--separate-git-dir=meta",
                "a",
                "main tree",
            ],
        );
        p.git(
            "main tree",
            &["worktree", "add", "--quiet", "-b", "child", "../child"],
        );
        fs::create_dir(p.0.join("copy")).unwrap();
        fs::copy(p.0.join("main tree/.git"), p.0.join("copy/.git")).unwrap();
        let child = p.identity("child");
        let unverified = p.identity("main tree");
        assert_ne!(unverified.project_id, child.project_id);
        assert_ne!(p.identity("copy").project_id, child.project_id);
        p.git(
            "main tree",
            &["config", "--local", "core.worktree", "../main tree"],
        );
        let main = p.identity("main tree");
        assert_eq!(main.scope_id, unverified.scope_id);
        assert_eq!(main.project_id, child.project_id);
        assert_ne!(main.scope_id, child.scope_id);
        assert_eq!(p.identity("child"), child);
        assert_ne!(p.identity("copy").project_id, main.project_id);
        assert_ne!(p.identity("copy").scope_id, main.scope_id);
    });
}

#[test]
fn project_id_does_not_join_clones_with_the_same_remote() {
    run_with_isolated_git_env(
        "project_id_does_not_join_clones_with_the_same_remote",
        || {
            let p = Project::with_linked_worktree();
            p.git("", &["clone", "--quiet", "--no-hardlinks", "a", "clone"]);
            let remote = "https://example.invalid/same/repository.git";
            for dir in ["a", "b"] {
                p.git(dir, &["remote", "add", "origin", remote]);
            }
            p.git("clone", &["remote", "set-url", "origin", remote]);
            let original = p.identity("a");
            let cloned = p.identity("clone");
            let separate = p.identity("b");
            assert_ne!(original.project_id, cloned.project_id);
            assert_ne!(original.project_id, separate.project_id);
            assert_ne!(cloned.project_id, separate.project_id);
            assert_ne!(original.scope_id, cloned.scope_id);
        },
    );
}

#[test]
fn project_id_isolates_non_git_empty_git_and_unverified_links() {
    run_with_isolated_git_env(
        "project_id_isolates_non_git_empty_git_and_unverified_links",
        || {
            let p = Project::with_linked_worktree();
            for dir in [
                "outside/one",
                "outside/two",
                "empty/.git",
                "empty/sub",
                "fake",
            ] {
                fs::create_dir_all(p.0.join(dir)).unwrap();
            }
            fs::write(
                p.0.join("fake/.git"),
                format!("gitdir: {}\n", p.0.join("a/.git").display()),
            )
            .unwrap();
            let dirs = [
                "a",
                "outside/one",
                "outside/two",
                "empty",
                "empty/sub",
                "fake",
            ];
            let ids: Vec<_> = dirs.iter().map(|dir| p.identity(dir).project_id).collect();
            for (i, id) in ids.iter().enumerate() {
                for other in &ids[i + 1..] {
                    assert_ne!(id, other);
                }
            }

            fs::copy(p.0.join("linked/.git"), p.0.join("fake/.git")).unwrap();
            assert_ne!(
                p.identity("fake").project_id,
                p.identity("linked").project_id
            );
            let backlink = p.0.join("a/.git/worktrees/linked/gitdir");
            let original = fs::read(&backlink).unwrap();
            fs::write(&backlink, "missing\n").unwrap();
            assert_ne!(p.identity("linked").project_id, p.identity("a").project_id);
            fs::remove_file(&backlink).unwrap();
            assert_ne!(p.identity("linked").project_id, p.identity("a").project_id);
            fs::write(&backlink, original).unwrap();
            assert_eq!(p.identity("linked").project_id, p.identity("a").project_id);
        },
    );
}

#[test]
fn moving_a_linked_worktree_keeps_project_but_changes_scope() {
    run_with_isolated_git_env(
        "moving_a_linked_worktree_keeps_project_but_changes_scope",
        || {
            let p = Project::with_linked_worktree();
            let original = p.identity("linked");
            p.git("a", &["worktree", "move", "../linked", "../moved tree"]);
            let moved = p.identity("moved tree");
            assert_eq!(original.project_id, moved.project_id);
            assert_eq!(moved.project_id, p.identity("a").project_id);
            assert_ne!(original.scope_id, moved.scope_id);
            assert_eq!(moved, p.identity("moved tree/sub"));
        },
    );
}

#[test]
fn moving_the_common_directory_changes_project_and_requires_repair() {
    run_with_isolated_git_env(
        "moving_the_common_directory_changes_project_and_requires_repair",
        || {
            let p = Project::with_linked_worktree();
            let original = p.identity("a");
            let linked = p.identity("linked");
            fs::rename(p.0.join("a"), p.0.join("relocated")).unwrap();
            let moved = p.identity("relocated");
            assert_ne!(original.project_id, moved.project_id);
            assert_ne!(original.scope_id, moved.scope_id);
            let broken = p.identity("linked");
            assert_ne!(broken.project_id, original.project_id);
            assert_ne!(
                broken.project_id, moved.project_id,
                "stale pointers must not share"
            );
            assert_eq!(broken.scope_id, linked.scope_id);
            p.git("relocated", &["worktree", "repair", "../linked"]);
            let repaired = p.identity("linked");
            assert_eq!(repaired.project_id, moved.project_id);
            assert_eq!(repaired.scope_id, linked.scope_id);
            assert_eq!(moved, p.identity("relocated/sub"));
        },
    );
}

#[cfg(unix)]
#[test]
fn project_id_handles_symlinks_and_unusual_paths() {
    run_with_isolated_git_env("project_id_handles_symlinks_and_unusual_paths", || {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};

        let p = Project::with_linked_worktree();
        let unusual_name = if cfg!(target_os = "linux") {
            OsString::from_vec(b"repository-\xff\n ".to_vec())
        } else {
            OsString::from("repository-한글\n ")
        };
        fs::rename(p.0.join("a"), p.0.join(&unusual_name)).unwrap();
        p.git(&unusual_name, &["worktree", "repair", "../linked"]);
        std::os::unix::fs::symlink(p.0.join(&unusual_name), p.0.join("alias")).unwrap();
        let root = p.identity(&unusual_name);
        assert_eq!(root, p.identity("alias/sub"));
        assert_eq!(root.project_id, p.identity("linked").project_id);
    });
}
#[test]
fn init_reports_an_unwritable_store() {
    let p = Project::new();
    fs::write(p.0.join(".tessbit"), "occupied").unwrap();
    let failure = p.call("a", &["init"], "");
    assert!(!failure.status.success());
    assert!(!failure.stderr.is_empty());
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

async fn storage_counts(conn: &mut SqliteConnection) -> (i64, i64) {
    let calls = query_scalar("SELECT count(*) FROM filter_event")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let measurements = query_scalar("SELECT count(*) FROM token_measurement")
        .fetch_one(conn)
        .await
        .unwrap();
    (calls, measurements)
}

async fn assert_latest_unmeasured(
    conn: &mut SqliteConnection,
    input_bytes: usize,
    output_bytes: usize,
    reason: &str,
) {
    let row = query(
        "SELECT f.input_bytes, f.output_bytes, m.* FROM filter_event f
         JOIN token_measurement m ON m.scope_id = f.scope_id AND m.call_id = f.id
         ORDER BY f.id DESC LIMIT 1",
    )
    .fetch_one(conn)
    .await
    .unwrap();
    assert_eq!(row.get::<i64, _>("input_bytes"), input_bytes as i64);
    assert_eq!(row.get::<i64, _>("output_bytes"), output_bytes as i64);
    assert_eq!(row.get::<String, _>("unmeasured"), reason);
    for column in ["tokenizer", "tokenizer_version"] {
        assert!(row.get::<Option<String>, _>(column).is_none());
    }
    for column in ["input_tokens", "output_tokens"] {
        assert!(row.get::<Option<i64>, _>(column).is_none());
    }
}

#[test]
fn anonymous_counter_results_are_not_attributed_to_the_builtin_tokenizer() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    let ws = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    let input = b"hello world";
    let mut output = Vec::new();
    let filtered =
        tessbit::filter_with_counter(tessbit::Mode::Logs, &input[..], &mut output, |text| {
            Ok(text.len() as u64)
        })
        .unwrap();
    assert_eq!(filtered.tokens.as_ref().unwrap().input_tokens, 11);
    assert_eq!(output, input);
    block_on(async {
        ws.record(tessbit::Mode::Logs, filtered).await.unwrap();
        let mut conn = p.db().await;
        assert_eq!(storage_counts(&mut conn).await, (1, 1));
        assert_latest_unmeasured(&mut conn, input.len(), output.len(), "custom_counter").await;
        conn.close().await.unwrap();
    });
}

#[test]
fn logs_and_json_store_one_measurement_per_call_without_content_or_arguments() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    let scope = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    block_on(async {
        let mut conn = p.db().await;
        for (mode, input, expected) in [
            (
                "logs",
                "private-log-line\nprivate-log-line\n",
                "private-log-line ×2\n",
            ),
            (
                "json",
                "{ \"private-key\": \"private-value\" }",
                "{\"private-key\":\"private-value\"}",
            ),
        ] {
            let out = p.call("a/sub", &["filter", "--mode", mode], input);
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, expected.as_bytes());
            assert!(out.stderr.is_empty(), "{out:?}");
            let row = query(
                "SELECT f.id, f.scope_id, f.input_bytes, f.output_bytes, m.*
                 FROM filter_event f JOIN token_measurement m
                 ON m.scope_id = f.scope_id AND m.call_id = f.id WHERE f.mode = ?",
            )
            .bind(mode)
            .fetch_one(&mut conn)
            .await
            .unwrap();
            assert_eq!(row.get::<i64, _>("id"), row.get::<i64, _>("call_id"));
            assert_eq!(row.get::<String, _>("scope_id"), scope.scope_id());
            assert_eq!(row.get::<i64, _>("input_bytes"), input.len() as i64);
            assert_eq!(row.get::<i64, _>("output_bytes"), expected.len() as i64);
            assert_eq!(row.get::<String, _>("tokenizer"), tessbit::TOKENIZER);
            assert_eq!(
                row.get::<String, _>("tokenizer_version"),
                tessbit::TOKENIZER_VERSION
            );
            assert_eq!(
                row.get::<i64, _>("input_tokens"),
                tessbit::count_tokens(input).unwrap() as i64
            );
            assert_eq!(
                row.get::<i64, _>("output_tokens"),
                tessbit::count_tokens(expected).unwrap() as i64
            );
            assert!(row.get::<Option<String>, _>("unmeasured").is_none());
        }
        assert_eq!(storage_counts(&mut conn).await, (2, 2));
        conn.close().await.unwrap();
    });
    let db = fs::read(p.0.join(".tessbit/tessbit.db")).unwrap();
    let text = String::from_utf8_lossy(&db);
    for secret in ["private-", "--mode", "filter --mode"] {
        assert!(!text.contains(secret), "stored {secret}");
    }
    assert_eq!(p.stats("a")["usage"], serde_json::json!([]));
}

#[test]
fn failed_call_measurement_and_commit_writes_roll_back_without_changing_stdout() {
    for setup in [
        "CREATE TRIGGER fail_write BEFORE INSERT ON token_measurement BEGIN SELECT RAISE(IGNORE); END",
        "CREATE TRIGGER fail_write BEFORE INSERT ON filter_event BEGIN SELECT RAISE(IGNORE); END",
        "CREATE TRIGGER fail_write BEFORE INSERT ON filter_event BEGIN SELECT RAISE(FAIL, 'injected write failure'); END",
        "CREATE TRIGGER fail_write BEFORE INSERT ON token_measurement BEGIN SELECT RAISE(FAIL, 'injected write failure'); END",
        "CREATE TRIGGER fail_write AFTER INSERT ON token_measurement BEGIN SELECT RAISE(FAIL, 'injected write failure'); END",
        "CREATE TABLE commit_failure(scope_id TEXT REFERENCES scope(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER fail_write AFTER INSERT ON token_measurement BEGIN INSERT INTO commit_failure VALUES ('missing'); END",
    ] {
        let p = Project::new();
        p.ok("a", &["init"], "");
        block_on(async {
            let mut conn = p.db().await;
            raw_sql(setup).execute(&mut conn).await.unwrap();
            for (mode, input, expected) in [
                ("logs", "private line\nprivate line\n", "private line ×2\n"),
                ("json", "[ 1, 2 ]", "[1,2]"),
            ] {
                let out = p.call("a", &["filter", "--mode", mode], input);
                assert!(out.status.success(), "{out:?}");
                assert_eq!(out.stdout, expected.as_bytes());
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("statistics unavailable"),
                    "{out:?}"
                );
                assert_eq!(storage_counts(&mut conn).await, (0, 0), "{setup}");
            }
            query("DROP TRIGGER fail_write")
                .execute(&mut conn)
                .await
                .unwrap();
            p.ok("a", &["filter", "--mode", "json"], "[ 42 ]");
            assert_eq!(storage_counts(&mut conn).await, (1, 1));
            conn.close().await.unwrap();
        });
    }
}

#[test]
fn filters_without_initialization_do_not_create_or_append_to_database() {
    let p = Project::new();
    for mode in ["pass", "logs", "json"] {
        let out = p.call("a", &["filter", "--mode", mode], "[ 42 ]");
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        assert!(!p.0.join(".tessbit").exists());
    }
    p.ok("b", &["init"], "");
    for mode in ["pass", "logs", "json"] {
        p.ok("a", &["filter", "--mode", mode], "[ 42 ]");
    }
    block_on(async {
        let mut conn = p.db().await;
        assert_eq!(storage_counts(&mut conn).await, (0, 0));
        conn.close().await.unwrap();
    });
}

#[test]
fn counter_failures_store_bytes_and_safe_unmeasured_reasons() {
    use tessbit::{Mode, Unmeasured};
    let p = Project::new();
    p.ok("a", &["init"], "");
    let ws = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    block_on(async {
        let mut conn = p.db().await;
        for mode in [Mode::Logs, Mode::Json] {
            for (reason, stored) in [
                (
                    Unmeasured::PreTokenizationFailed("private-input --private-arg".into()),
                    "pre_tokenization_failed",
                ),
                (
                    Unmeasured::TokenizerUnavailable("private-input --private-arg".into()),
                    "tokenizer_unavailable",
                ),
            ] {
                for fail_on in [1, 2] {
                    let mut calls = 0;
                    let mut output = Vec::new();
                    let input = b"[ 1, 2 ]";
                    let filtered =
                        tessbit::filter_with_counter(mode, &input[..], &mut output, |_| {
                            calls += 1;
                            if calls == fail_on {
                                Err(reason.clone())
                            } else {
                                Ok(42)
                            }
                        })
                        .unwrap();
                    assert_eq!(calls, fail_on);
                    assert_eq!(filtered.tokens, Err(reason.clone()));
                    ws.record(mode, filtered).await.unwrap();
                    assert_latest_unmeasured(&mut conn, input.len(), output.len(), stored).await;
                }
            }
        }
        assert_eq!(storage_counts(&mut conn).await, (8, 8));
        conn.close().await.unwrap();
    });
    let db = fs::read(p.0.join(".tessbit/tessbit.db")).unwrap();
    assert!(!String::from_utf8_lossy(&db).contains("private-"));
}

#[test]
fn pass_and_filter_fallbacks_store_explicit_unmeasured_states() {
    use tessbit::Mode;
    let p = Project::new();
    p.ok("a", &["init"], "");
    let ws = tessbit::Workspace::new(&p.0.join("a"), &p.0).unwrap();
    block_on(async {
        let mut conn = p.db().await;
        for (mode, input, reason) in [
            (Mode::Pass, vec![0xff], "streaming_pass"),
            (Mode::Logs, vec![0xff], "invalid_utf8"),
            (Mode::Json, vec![b'a'; 65537], "token_span_too_long"),
            (
                Mode::Logs,
                vec![b'a'; 8 * 1024 * 1024 + 1],
                "input_too_large",
            ),
        ] {
            let mut output = Vec::new();
            let filtered = tessbit::filter_with_counter(mode, &input[..], &mut output, |_| {
                panic!("fallback must not count tokens")
            })
            .unwrap();
            assert_eq!(output, input);
            ws.record(mode, filtered).await.unwrap();
            assert_latest_unmeasured(&mut conn, input.len(), output.len(), reason).await;
        }
        assert_eq!(storage_counts(&mut conn).await, (4, 4));
        conn.close().await.unwrap();
    });
}

#[cfg(unix)]
#[test]
fn failed_output_records_neither_call_nor_measurement() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    for mode in ["pass", "logs", "json"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(["filter", "--mode", mode])
            .env_clear()
            .env("HOME", &p.0)
            .env("USERPROFILE", &p.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(p.0.join("a"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        child.stdin.take().unwrap().write_all(b"[ 1, 2 ]").unwrap();
        let out = bounded_output(child, Duration::from_secs(5));
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(!out.stderr.is_empty());
    }
    block_on(async {
        let mut conn = p.db().await;
        assert_eq!(storage_counts(&mut conn).await, (0, 0));
        conn.close().await.unwrap();
    });
}

#[test]
fn counts_utf8_bytes_only_for_registered_worktrees() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    assert_eq!(p.stats("a")["total"]["savings_percent"], 0.0);
    let args = ["filter", "--mode", "logs"];
    let line = "연결 재시도\n";
    let input = line.repeat(5);
    let output = p.ok("a/sub", &args, &input);
    assert_eq!(output, "연결 재시도 ×5\n");
    p.ok("a", &args, "끝");
    p.ok("a", &["init"], "");
    let report = p.stats("a");
    let row = &report["total"];
    assert_eq!(
        report
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "daily",
            "filters",
            "measurements",
            "schema_version",
            "scope_id",
            "token_measurements",
            "total",
            "usage"
        ]
    );
    assert_eq!(
        row.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "calls",
            "day",
            "input_bytes",
            "mode",
            "output_bytes",
            "saved_bytes",
            "savings_percent",
            "tokens"
        ]
    );
    let input_bytes = input.len() + "끝".len();
    let saved = input.len() - output.len();
    assert_eq!(row["calls"], 2);
    assert_eq!(row["input_bytes"], input_bytes);
    assert_eq!(row["output_bytes"], input_bytes - saved);
    assert_eq!(row["saved_bytes"], saved);
    assert!(
        (row["savings_percent"].as_f64().unwrap() - 100.0 * saved as f64 / input_bytes as f64)
            .abs()
            < 1e-10
    );
    assert_eq!(report["filters"][0]["mode"], "logs");
    p.ok("b", &args, &input);
    p.ok("b", &["init"], "");
    assert_eq!(p.stats("b")["total"]["calls"], 0);
    assert_eq!(report, p.stats("a/sub"));
    let daily: serde_json::Value =
        serde_json::from_str(&p.ok("a", &["stats", "--json", "--daily"], "")).unwrap();
    assert_eq!(daily["filters"][0]["day"].as_str().unwrap().len(), 10);
    assert_eq!(daily["total"], *row);
    assert_eq!(
        p.call("a", &["stats", "--json", "--json"], "")
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn corrupt_database_does_not_change_stdout() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    fs::write(p.0.join(".tessbit/tessbit.db"), "corrupt").unwrap();
    let out = p.call("a", &["filter", "--mode", "json"], "[ 42 ]");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"[42]");
    assert!(!out.stderr.is_empty());
}

#[test]
fn import_is_idempotent_scoped_and_excludes_content() {
    let p = Project::new();
    let args = ["usage", "import"];
    let response = r#"{"id":"r1","model":"m","provider":"provider-a","created_at":86400,"input":"private-prompt","output":"private-answer","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":60},"output_tokens":20}}"#;
    assert!(!p.call("a", &args, response).status.success());
    p.ok("a", &["init"], "");
    assert_eq!(p.ok("a", &args, response), "Imported\n");
    assert_eq!(p.ok("a/sub", &args, response), "Already imported\n");
    let report = p.stats("a");
    assert_eq!(report["total"]["calls"], 0);
    assert_eq!(
        report["usage"],
        serde_json::json!([{
            "day":null,"provider":"provider-a","model":"m","responses":1,
            "input_tokens":100,"cached_tokens":60,"uncached_tokens":40,"output_tokens":20
        }])
    );
    let second = r#"{"id":"r2","model":"m","provider":"provider-a","created_at":0,"usage":{"input_tokens":50}}"#;
    p.ok("a", &args, second);
    let aggregate = p.stats("a");
    let tokens = &aggregate["usage"][0];
    assert_eq!(tokens["input_tokens"], 150);
    for field in ["cached_tokens", "uncached_tokens", "output_tokens"] {
        assert!(tokens.get(field).unwrap().is_null());
    }
    p.ok(
        "a",
        &args,
        &second.replace("r2", "r3").replace("\"m\"", "\"m2\""),
    );
    let daily: serde_json::Value =
        serde_json::from_str(&p.ok("a", &["stats", "--daily", "--json"], "")).unwrap();
    let rows = daily["usage"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["day"], "1970-01-01");
    assert_eq!(rows[1]["model"], "m2");
    assert_eq!(rows[2]["day"], "1970-01-02");
    p.ok("b", &["init"], "");
    assert_eq!(p.ok("b", &args, response), "Imported\n");
    let db = fs::read(p.0.join(".tessbit/tessbit.db")).unwrap();
    assert!(!String::from_utf8_lossy(&db).contains("private-"));
}

#[test]
fn invalid_usage_is_rejected_without_writing() {
    let p = Project::new();
    p.ok("a", &["init"], "");
    for usage in [
        r#"{"input_tokens":1,"input_tokens_details":{"cached_tokens":2}}"#,
        r#"{"input_tokens":-1}"#,
        r#"{"output_tokens":"3"}"#,
        "{}",
    ] {
        let data = format!(r#"{{"id":"r","usage":{usage}}}"#);
        let out = p.call("a", &["usage", "import"], &data);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    assert_eq!(p.stats("a")["usage"], serde_json::json!([]));
}
