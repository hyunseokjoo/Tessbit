use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn outside_git(cwd: &Path) -> bool {
    !has_git_marker(cwd) && git_output(cwd, &["rev-parse", "--git-dir"]).is_none()
}

fn has_git_marker(cwd: &Path) -> bool {
    cwd.ancestors().any(|dir| {
        !matches!(
            dir.join(".git").symlink_metadata(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        )
    })
}

fn git_output(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut git = Command::new("git");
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

pub fn worktree_root(cwd: &Path) -> Option<PathBuf> {
    let (root, marker) = cwd.ancestors().find_map(|dir| {
        let marker = dir.join(".git");
        match marker.symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            _ => Some((dir, marker)),
        }
    })?;
    match plain_git_dir(&marker) {
        Some(git_dir) if !cwd.starts_with(&git_dir) => Some(root.to_path_buf()),
        _ => git_worktree_root(cwd),
    }
}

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

pub fn verified_common_dir(root: &Path) -> Option<PathBuf> {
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
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("gitdir");
        fs::write(&path, vec![b'x'; 64 * 1024]).unwrap();
        assert_eq!(read_backlink(&path).map(|b| b.len()), Some(64 * 1024));
        fs::write(&path, vec![b'x'; 64 * 1024 + 1]).unwrap();
        assert_eq!(read_backlink(&path), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
