use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-pr32-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("projects/.git")).unwrap();
        for dir in ["one", "two"] {
            fs::create_dir(root.join("projects").join(dir)).unwrap();
        }
        Self(root)
    }

    fn call(&self, dir: &str, args: &[&str], data: &str) -> Output {
        self.call_with_path(dir, args, data, "/usr/bin:/bin", &[])
    }

    fn call_with_path(
        &self,
        dir: &str,
        args: &[&str],
        data: &str,
        path: &str,
        env: &[(&str, &str)],
    ) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("PATH", path)
            .envs(env.iter().copied())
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
        let out = child.wait_with_output().unwrap();
        println!(
            "cwd={dir} tessbit {}\nstdin={data}\nexit={}\nstdout={}stderr={}",
            args.join(" "),
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn ok(&self, dir: &str, args: &[&str], data: &str) -> String {
        let out = self.call(dir, args, data);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn stats(&self, dir: &str, daily: bool) -> serde_json::Value {
        let args = if daily {
            vec!["stats", "--daily", "--json"]
        } else {
            vec!["stats", "--json"]
        };
        serde_json::from_str(&self.ok(dir, &args, "")).unwrap()
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn response(id: &str, day: i64, provider: &str, model: &str, usage: &str) -> String {
    format!(
        r#"{{"id":"{id}","created_at":{day},"provider":"{provider}","model":"{model}","usage":{usage}}}"#
    )
}

#[test]
fn p1_non_git_projects_do_not_share_history_or_response_ids() {
    let p = Project::new();
    p.ok("projects/one", &["init"], "");
    p.ok("projects/one", &["filter"], "abc");
    let first = response("same", 0, "p", "m", r#"{"input_tokens":1}"#);
    p.ok("projects/one", &["usage", "import"], &first);
    let status = p.ok("projects/two", &["status"], "");
    let untouched = p.stats("projects/two", false);
    p.ok("projects/two", &["init"], "");
    let second = response("same", 0, "p", "m", r#"{"input_tokens":2}"#);
    let imported = p.ok("projects/two", &["usage", "import"], &second);
    assert!(status.contains("Initialized: false"));
    assert_eq!(untouched["total"]["calls"], 0);
    assert_eq!(untouched["usage"], serde_json::json!([]));
    assert_eq!(imported, "Imported\n");
    let one = p.stats("projects/one", false);
    let two = p.stats("projects/two", false);
    assert_ne!(one["scope_id"], two["scope_id"]);
    assert_eq!(one["total"]["input_bytes"], 3);
    assert_eq!(one["usage"][0]["input_tokens"], 1);
    assert_eq!(two["total"]["calls"], 0);
    assert_eq!(two["usage"][0]["input_tokens"], 2);
}

#[test]
fn p2_overflow_import_is_atomic_and_duplicates_stay_idempotent() {
    let p = Project::new();
    p.ok("projects/one", &["init"], "");
    let first = response("first", 0, "p", "m", r#"{"input_tokens":1}"#);
    p.ok("projects/one", &["usage", "import"], &first);
    let huge = response(
        "huge",
        0,
        "p",
        "m",
        r#"{"input_tokens":9223372036854775807}"#,
    );
    let rejected = p.call("projects/one", &["usage", "import"], &huge);
    p.call("projects/one", &["stats"], "");
    p.call("projects/one", &["stats", "--daily", "--json"], "");
    assert_eq!(
        rejected.status.code(),
        Some(1),
        "aggregate overflow must be rejected before insert"
    );
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("usage counter total exceeds"));
    assert_eq!(p.stats("projects/one", false)["usage"][0]["responses"], 1);
    let duplicate = response(
        "first",
        0,
        "p",
        "m",
        r#"{"input_tokens":9223372036854775807}"#,
    );
    assert_eq!(
        p.ok("projects/one", &["usage", "import"], &duplicate),
        "Already imported\n"
    );
    let valid_retry = response("huge", 0, "p", "m", r#"{"input_tokens":2}"#);
    assert_eq!(
        p.ok("projects/one", &["usage", "import"], &valid_retry),
        "Imported\n"
    );
    assert_eq!(p.stats("projects/one", true)["usage"][0]["input_tokens"], 3);
}

#[test]
fn p2_legacy_overflow_stats_are_exact_and_keep_filter_statistics() {
    use sqlx_core::{connection::ConnectOptions, query::query};
    use sqlx_sqlite::SqliteConnectOptions;
    let p = Project::new();
    p.ok("projects/one", &["init"], "");
    p.ok("projects/one", &["filter"], "abc");
    let first = response(
        "first",
        0,
        "p",
        "m",
        r#"{"input_tokens":1,"input_tokens_details":{"cached_tokens":1},"output_tokens":1}"#,
    );
    p.ok("projects/one", &["usage", "import"], &first);
    let scope = p.stats("projects/one", false)["scope_id"]
        .as_str()
        .unwrap()
        .to_owned();
    futures_executor::block_on(async {
        let mut conn = SqliteConnectOptions::new()
            .filename(p.0.join(".tessbit/tessbit.db"))
            .connect()
            .await
            .unwrap();
        for (id, day) in [("huge", 0), ("next-day", 86400)] {
            query("INSERT INTO usage(scope_id,response_id,occurred_at,provider,model,input_tokens,cached_tokens,output_tokens) VALUES (?,?,?,'p','m',9223372036854775807,9223372036854775807,9223372036854775807)")
                .bind(&scope).bind(id).bind(day).execute(&mut conn).await.unwrap();
        }
    });
    let plain = p.call("projects/one", &["stats"], "");
    let daily_output = p.call("projects/one", &["stats", "--daily", "--json"], "");
    assert!(plain.status.success(), "{plain:?}");
    assert!(daily_output.status.success(), "{daily_output:?}");
    let text = String::from_utf8(plain.stdout).unwrap();
    assert!(text.contains("18446744073709551615"));
    assert!(text.contains("pass"));
    let aggregate = p.stats("projects/one", false);
    for counter in ["input_tokens", "cached_tokens", "output_tokens"] {
        assert_eq!(aggregate["usage"][0][counter].as_u64(), Some(u64::MAX));
    }
    assert_eq!(aggregate["usage"][0]["uncached_tokens"], 0);
    assert_eq!(aggregate["usage"][0]["responses"], 3);
    let daily = p.stats("projects/one", true);
    assert_eq!(
        daily["usage"][0]["input_tokens"].as_u64(),
        Some(9223372036854775808)
    );
    assert_eq!(daily["usage"][1]["input_tokens"], i64::MAX);
    assert_eq!(daily["usage"][0]["day"], "1970-01-01");
    assert_eq!(daily["usage"][1]["day"], "1970-01-02");
    assert_eq!(aggregate["total"]["calls"], 1);
    assert_eq!(aggregate["total"]["input_bytes"], 3);
    assert_eq!(aggregate["total"], daily["total"]);
    assert_eq!(daily["filters"][0]["mode"], "pass");
    assert_eq!(
        p.ok("projects/one", &["usage", "import"], &first),
        "Already imported\n"
    );
    futures_executor::block_on(async {
        let mut conn = SqliteConnectOptions::new()
            .filename(p.0.join(".tessbit/tessbit.db"))
            .connect()
            .await
            .unwrap();
        for id in ["beyond-u64-one", "beyond-u64-two"] {
            query("INSERT INTO usage(scope_id,response_id,occurred_at,provider,model,input_tokens,cached_tokens,output_tokens) VALUES (?,?,0,'p','m',9223372036854775807,9223372036854775807,9223372036854775807)")
                .bind(&scope).bind(id).execute(&mut conn).await.unwrap();
        }
    });
    for args in [vec!["stats"], vec!["stats", "--json"]] {
        let output = p.ok("projects/one", &args, "");
        assert!(output.contains("36893488147419103229"));
    }
    let daily = p.ok("projects/one", &["stats", "--daily", "--json"], "");
    assert!(daily.contains("27670116110564327422"));
}

#[test]
fn p1_real_git_roots_worktrees_environment_and_missing_git() {
    let p = Project::new();
    p.git(&["init", "projects/one"]);
    p.git(&[
        "-C",
        "projects/one",
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.test",
        "commit",
        "--allow-empty",
        "-m",
        "initial",
    ]);
    p.git(&[
        "-C",
        "projects/one",
        "worktree",
        "add",
        "-b",
        "linked",
        "../two",
    ]);
    fs::create_dir(p.0.join("projects/one/sub")).unwrap();
    let root = p.ok("projects/one", &["init"], "");
    assert_eq!(root, p.ok("projects/one/sub", &["init"], ""));
    assert!(
        p.ok("projects/two", &["status"], "")
            .contains("Initialized: false")
    );
    assert_ne!(root, p.ok("projects/two", &["init"], ""));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(p.0.join("projects/one"), p.0.join("alias")).unwrap();
        assert_eq!(root, p.ok("alias", &["init"], ""));
    }
    let expected = p.ok("projects/one/sub", &["status"], "");
    let git_dir = p.0.join("projects/two/.git");
    let git_work_tree = p.0.join("projects/two");
    let poisoned = p.call_with_path(
        "projects/one/sub",
        &["status"],
        "",
        "/usr/bin:/bin",
        &[
            ("GIT_DIR", git_dir.to_str().unwrap()),
            ("GIT_WORK_TREE", git_work_tree.to_str().unwrap()),
            ("GIT_CEILING_DIRECTORIES", "/"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "core.bare"),
            ("GIT_CONFIG_VALUE_0", "true"),
        ],
    );
    assert!(poisoned.status.success());
    assert_eq!(String::from_utf8(poisoned.stdout).unwrap(), expected);
    let missing_git = p.call_with_path("projects/one/sub", &["status"], "", "", &[]);
    assert!(missing_git.status.success());
    // The root is read from disk, so the scope no longer depends on git being on PATH.
    assert_eq!(String::from_utf8(missing_git.stdout).unwrap(), expected);
}

#[test]
fn p2_counter_limits_respect_groups_days_nulls_and_scopes() {
    let p = Project::new();
    p.ok("projects/one", &["init"], "");
    for (model, usage, extra) in [
        (
            "input",
            r#"{"input_tokens":9223372036854775807}"#,
            r#"{"input_tokens":1}"#,
        ),
        (
            "cached",
            r#"{"input_tokens_details":{"cached_tokens":9223372036854775807}}"#,
            r#"{"input_tokens_details":{"cached_tokens":1}}"#,
        ),
        (
            "output",
            r#"{"output_tokens":9223372036854775807}"#,
            r#"{"output_tokens":1}"#,
        ),
    ] {
        let huge = response(model, 0, "p", model, usage);
        p.ok("projects/one", &["usage", "import"], &huge);
        let across_day = response(&format!("{model}-overflow"), 86400, "p", model, extra);
        let out = p.call("projects/one", &["usage", "import"], &across_day);
        assert_eq!(out.status.code(), Some(1));
        let other_provider = response(&format!("{model}-provider"), 0, "other", model, usage);
        p.ok("projects/one", &["usage", "import"], &other_provider);
        let other_model = response(
            &format!("{model}-model"),
            0,
            "p",
            &format!("{model}-other"),
            usage,
        );
        p.ok("projects/one", &["usage", "import"], &other_model);
    }
    let null =
        r#"{"id":"null","created_at":253402300799,"usage":{"input_tokens":9223372036854775807}}"#;
    p.ok("projects/one", &["usage", "import"], null);
    let out = p.call(
        "projects/one",
        &["usage", "import"],
        &null.replace("\"null\"", "\"null-two\""),
    );
    assert_eq!(out.status.code(), Some(1));
    let missing = response("unknown-input", 0, "p", "input", r#"{"output_tokens":1}"#);
    p.ok("projects/one", &["usage", "import"], &missing);
    let stats = p.stats("projects/one", false);
    let input = stats["usage"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["provider"] == "p" && r["model"] == "input")
        .unwrap();
    assert!(input["input_tokens"].is_null());
    assert!(input["cached_tokens"].is_null());
    assert!(input["uncached_tokens"].is_null());
    assert!(input["output_tokens"].is_null());
    let hidden_overflow = response("still-overflows", 0, "p", "input", r#"{"input_tokens":1}"#);
    assert_eq!(
        p.call("projects/one", &["usage", "import"], &hidden_overflow)
            .status
            .code(),
        Some(1)
    );
    let daily = p.stats("projects/one", true);
    assert!(
        daily["usage"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["day"] == "9999-12-31")
    );
    p.ok("projects/two", &["init"], "");
    p.ok("projects/two", &["usage", "import"], null);
    assert_eq!(p.stats("projects/two", false)["usage"][0]["responses"], 1);
}

#[test]
fn p2_concurrent_imports_cannot_bypass_the_total_check() {
    let p = Project::new();
    p.ok("projects/one", &["init"], "");
    let a = response("a", 0, "p", "m", r#"{"input_tokens":9223372036854775807}"#);
    let b = response("b", 0, "p", "m", r#"{"input_tokens":9223372036854775807}"#);
    let outputs = std::thread::scope(|scope| {
        let first = scope.spawn(|| p.call("projects/one", &["usage", "import"], &a));
        let second = scope.spawn(|| p.call("projects/one", &["usage", "import"], &b));
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(outputs.iter().filter(|o| o.status.success()).count(), 1);
    let failure = outputs.iter().find(|o| !o.status.success()).unwrap();
    assert!(String::from_utf8_lossy(&failure.stderr).contains("usage counter total exceeds"));
    let stats = p.stats("projects/one", false);
    assert_eq!(stats["usage"][0]["responses"], 1);
    assert_eq!(stats["usage"][0]["input_tokens"], i64::MAX);
    let stored = if outputs[0].status.success() { &a } else { &b };
    assert_eq!(
        p.ok("projects/one", &["usage", "import"], stored),
        "Already imported\n"
    );
}
