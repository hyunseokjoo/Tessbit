use super::*;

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
    run_with_isolated_git_env(
        module_path!(),
        "project_id_rejects_symlink_laundered_backlink",
        || {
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
        },
    );
}

#[cfg(unix)]
#[test]
fn project_id_rejects_fifo_backlink() {
    run_with_isolated_git_env(module_path!(), "project_id_rejects_fifo_backlink", || {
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
    run_with_isolated_git_env(module_path!(), "status_rejects_fifo_backlink", || {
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
    run_with_isolated_git_env(
        module_path!(),
        "project_id_isolates_nested_empty_git",
        || {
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
        },
    );
}

#[test]
fn project_id_rejects_malformed_backlinks() {
    run_with_isolated_git_env(
        module_path!(),
        "project_id_rejects_malformed_backlinks",
        || {
            let p = Project::with_linked_worktree();
            let original = p.identity("linked");
            let backlink = p.0.join("a/.git/worktrees/linked/gitdir");
            let valid = fs::read(&backlink).unwrap();
            let other = p.0.join("linked/not-git");
            fs::copy(p.0.join("linked/.git"), &other).unwrap();
            let wrong_name = format!("{}\n", other.display()).into_bytes();
            let wrong_parent = format!("{}\n", p.0.join("b/.git").display()).into_bytes();
            for invalid in [vec![], b"missing\n".to_vec(), wrong_name, wrong_parent] {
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

fn reads_padded_backlink(p: &Project, len: usize) -> bool {
    let backlink = p.0.join("a/.git/worktrees/linked/gitdir");
    let valid = fs::read(&backlink).unwrap();
    let mut padded = vec![b'/'; len - valid.len()];
    padded.extend(valid);
    fs::write(&backlink, padded).unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(86_400);
    fs::File::options()
        .write(true)
        .open(&backlink)
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(old))
        .unwrap();
    p.identity("linked");
    fs::metadata(&backlink).unwrap().accessed().unwrap() != old
}

#[test]
fn project_id_reads_a_backlink_at_the_size_limit() {
    run_with_isolated_git_env(
        module_path!(),
        "project_id_reads_a_backlink_at_the_size_limit",
        || {
            let p = Project::with_linked_worktree();
            assert!(reads_padded_backlink(&p, 64 * 1024));
        },
    );
}

#[test]
fn project_id_does_not_read_a_backlink_over_the_size_limit() {
    run_with_isolated_git_env(
        module_path!(),
        "project_id_does_not_read_a_backlink_over_the_size_limit",
        || {
            let p = Project::with_linked_worktree();
            assert!(!reads_padded_backlink(&p, 64 * 1024 + 1));
        },
    );
}

#[test]
fn project_id_rejects_a_worktree_git_dir_outside_the_registry() {
    run_with_isolated_git_env(
        module_path!(),
        "project_id_rejects_a_worktree_git_dir_outside_the_registry",
        || {
            let p = Project::with_linked_worktree();
            let root = p.identity("a");
            let linked = p.identity("linked");
            assert_eq!(root.project_id, linked.project_id);
            let outside = p.0.join("a/.git/outside");
            fs::create_dir(&outside).unwrap();
            fs::rename(p.0.join("a/.git/worktrees/linked"), outside.join("linked")).unwrap();
            fs::write(
                p.0.join("linked/.git"),
                format!("gitdir: {}\n", outside.join("linked").display()),
            )
            .unwrap();
            let moved = p.identity("linked");
            assert_ne!(root.project_id, moved.project_id);
            assert_eq!(linked.scope_id, moved.scope_id);
        },
    );
}

#[test]
fn project_id_isolates_a_git_dir_that_git_does_not_recognize() {
    run_with_isolated_git_env(
        module_path!(),
        "project_id_isolates_a_git_dir_that_git_does_not_recognize",
        || {
            let p = Project::new();
            let marker = p.0.join("a/sub/.git");
            fs::create_dir_all(marker.join("objects")).unwrap();
            fs::write(marker.join("HEAD"), "ref: refs/heads/main\n").unwrap();
            fs::write(marker.join("config"), "").unwrap();
            let outer = p.identity("a");
            let inner = p.identity("a/sub");
            assert_ne!(outer.project_id, inner.project_id);
            assert_ne!(outer.scope_id, inner.scope_id);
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
        module_path!(),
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
    run_with_isolated_git_env(
        module_path!(),
        "submodule_shares_project_with_its_own_linked_tree",
        || {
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
        },
    );
}

#[test]
fn separate_git_dir_checks_the_main_worktree_backlink() {
    run_with_isolated_git_env(
        module_path!(),
        "separate_git_dir_checks_the_main_worktree_backlink",
        || {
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
        },
    );
}

#[test]
fn project_id_does_not_join_clones_with_the_same_remote() {
    run_with_isolated_git_env(
        module_path!(),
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
        module_path!(),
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
        module_path!(),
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
        module_path!(),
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
    run_with_isolated_git_env(
        module_path!(),
        "project_id_handles_symlinks_and_unusual_paths",
        || {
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
        },
    );
}
#[test]
fn init_reports_an_unwritable_store() {
    let p = Project::new();
    fs::write(p.0.join(".tessbit"), "occupied").unwrap();
    let failure = p.call("a", &["init"], "");
    assert!(!failure.status.success());
    assert!(!failure.stderr.is_empty());
}
