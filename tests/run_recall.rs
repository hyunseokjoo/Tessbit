#![cfg(unix)]

use std::{
    fs,
    process::{Command, Output},
};

#[path = "common/sandbox.rs"]
mod sandbox;
use sandbox::{TempDir, tessbit};

const CHILD: &str = r#"printf 'connecting to db\r\n%.0s' $(seq 40); printf '연결됨 ✓\r\n마지막 줄\n'; echo '경고: stderr 원문' >&2; exit 7"#;

struct Sandbox(TempDir);

impl Sandbox {
    fn new() -> Self {
        let root = TempDir::new();
        for dir in ["home", "a", "b"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self(root)
    }

    fn call(&self, dir: &str, args: &[&str]) -> Output {
        tessbit(&self.0.join("home"))
            .args(args)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(self.0.join(dir))
            .output()
            .unwrap()
    }

    fn ok(&self, dir: &str, args: &[&str]) -> Output {
        let out = self.call(dir, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        out
    }
}

fn original() -> Vec<u8> {
    Command::new("/bin/sh")
        .args(["-c", CHILD])
        .output()
        .unwrap()
        .stdout
}

#[test]
fn run_recall_restores_the_exact_stdout_of_a_failing_child() {
    let sandbox = Sandbox::new();
    sandbox.ok("a", &["init"]);
    sandbox.ok("b", &["init"]);
    let out = sandbox.call("a", &["run", "--store", "--", "/bin/sh", "-c", CHILD]);
    assert_eq!(out.status.code(), Some(7));
    let original = original();
    assert!(original.ends_with("마지막 줄\n".as_bytes()));
    assert!(out.stdout.len() < original.len() / 4, "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let (child, notice) = stderr.split_once('\n').unwrap();
    assert_eq!(child, "경고: stderr 원문");
    let reference = notice
        .strip_prefix("tessbit: original stored; restore with: tessbit recall ")
        .and_then(|rest| rest.strip_suffix('\n'))
        .unwrap();

    assert_eq!(sandbox.ok("a", &["recall", reference]).stdout, original);
    let other = sandbox.call("b", &["recall", reference]);
    assert!(!other.status.success() && other.stdout.is_empty());

    sandbox.ok("a", &["forget", reference]);
    let forgotten = sandbox.call("a", &["recall", reference]);
    assert!(!forgotten.status.success() && forgotten.stdout.is_empty());
    assert!(!sandbox.call("a", &["forget", reference]).status.success());

    let stats = String::from_utf8(sandbox.ok("a", &["stats", "--json"]).stdout).unwrap();
    assert!(stats.contains("\"calls\":1,"), "{stats}");
}

#[test]
fn run_recall_announces_nothing_without_store_or_saving() {
    let sandbox = Sandbox::new();
    sandbox.ok("a", &["init"]);
    let plain = sandbox.call("a", &["run", "--", "/bin/sh", "-c", CHILD]);
    assert_eq!(plain.status.code(), Some(7));
    assert_eq!(plain.stderr, "경고: stderr 원문\n".as_bytes());

    let small = sandbox.call(
        "a",
        &[
            "run",
            "--store",
            "--",
            "/bin/sh",
            "-c",
            "printf 'one\\r\\n두'",
        ],
    );
    assert_eq!(small.status.code(), Some(0));
    assert_eq!(small.stdout, "one\r\n두".as_bytes());
    assert!(small.stderr.is_empty(), "{small:?}");
}

#[test]
fn run_recall_returns_the_original_when_storage_fails() {
    let sandbox = Sandbox::new();
    fs::write(sandbox.0.join("home/.tessbit"), b"not a directory").unwrap();
    let out = sandbox.call("a", &["run", "--store", "--", "/bin/sh", "-c", CHILD]);
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(out.stdout, original());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("tessbit: original storage unavailable; returned original output"),
    );
}
