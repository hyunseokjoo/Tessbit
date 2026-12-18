//! Run after TB-15 and the run CLI are registered in an integration copy.
//! Every child, cwd, HOME, and database below is synthetic and disposable.
#![cfg(unix)]

use std::{
    ffi::OsStr,
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sandbox {
    root: PathBuf,
    home: PathBuf,
    cwd: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-run-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let home = root.join("home");
        let cwd = root.join("working directory");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&cwd).unwrap();
        Self { root, home, cwd }
    }

    fn call(&self, args: &[&OsStr], input: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_CONFIG_HOME", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env("XDG_STATE_HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TB_RUN_MARKER", self.root.join("executions"))
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Output {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        let output = self.call(&args, b"");
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        output
    }

    fn script(&self, body: &str) -> PathBuf {
        let path = self.root.join("synthetic child ; literal");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn run(&self, program: &Path, args: &[&OsStr], input: &[u8]) -> Output {
        let mut command = vec![OsStr::new("run"), OsStr::new("--"), program.as_os_str()];
        command.extend_from_slice(args);
        self.call(&command, input)
    }

    fn stats(&self) -> serde_json::Value {
        serde_json::from_slice(&self.ok(&["stats", "--json"]).stdout).unwrap()
    }

    fn assert_single_record(&self, mode: &str, input: usize, output: usize) {
        let stats = self.stats();
        assert_eq!(stats["total"]["calls"], 1, "{stats}");
        assert_eq!(stats["total"]["input_bytes"], input, "{stats}");
        assert_eq!(stats["total"]["output_bytes"], output, "{stats}");
        let filters = stats["filters"].as_array().unwrap();
        assert_eq!(filters.len(), 1, "{stats}");
        assert_eq!(filters[0]["mode"], mode, "{stats}");
        assert_eq!(filters[0]["calls"], 1, "{stats}");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn compacts_stdout_preserves_stderr_exit_seven_and_one_execution_one_record() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["init"]);
    let program = sandbox.script(
        "printf 'once\\n' >> \"$TB_RUN_MARKER\"\n\
         i=0; while [ \"$i\" -lt 10 ]; do printf 'retrying connection\\n'; i=$((i+1)); done\n\
         printf 'same error\\r\\n\\377\\000' >&2\nexit 7",
    );
    let output = sandbox.run(&program, &[], b"");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stdout, "retrying connection ×10\n".as_bytes());
    assert_eq!(output.stderr, b"same error\r\n\xff\x00");
    assert_eq!(
        fs::read(sandbox.root.join("executions")).unwrap(),
        b"once\n"
    );
    sandbox.assert_single_record(
        "logs",
        "retrying connection\n".len() * 10,
        output.stdout.len(),
    );
}

#[test]
fn missing_executable_returns_127_and_records_nothing() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["init"]);
    let output = sandbox.run(&sandbox.root.join("missing-executable"), &[], b"");
    assert_eq!(output.status.code(), Some(127));
    assert!(output.stdout.is_empty());
    assert_eq!(sandbox.stats()["total"]["calls"], 0);
}

#[test]
fn forwards_literal_arguments_cwd_and_stdin_without_shell_reinterpretation() {
    let sandbox = Sandbox::new();
    let program = sandbox.script(
        "printf '%s\\n' \"$PWD\"\nprintf '<%s>\\n' \"$@\"\n\
         IFS= read -r line; printf '%s\\n' \"$line\"",
    );
    let args = [
        "two words",
        "$(touch injected);$HOME`pwd`*",
        "",
        "--flag",
        "한글",
    ];
    let literal: Vec<_> = args.iter().map(OsStr::new).collect();
    let input = b"stdin $HOME; * \\ untouched\n";
    let output = sandbox.run(&program, &literal, input);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut expected = format!("{}\n", sandbox.cwd.canonicalize().unwrap().display());
    expected.extend(args.map(|arg| format!("<{arg}>\n")));
    expected.push_str(std::str::from_utf8(input).unwrap());
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(!sandbox.cwd.join("injected").exists());
    assert!(!sandbox.home.join(".tessbit").exists());
}

#[test]
fn disabled_logs_keep_original_and_record_once_as_pass() {
    for code in [0, 7] {
        let sandbox = Sandbox::new();
        sandbox.ok(&["init"]);
        sandbox.ok(&["bit", "disable", "compression.logs"]);
        let program = sandbox.script(&format!(
            "printf 'once\\n' >> \"$TB_RUN_MARKER\"\n\
             printf 'a repeated log line\\na repeated log line\\na repeated log line\\n'\n\
             printf 'disabled stderr\\r\\n\\377' >&2\nexit {code}",
        ));
        let output = sandbox.run(&program, &[], b"");
        let expected = b"a repeated log line\na repeated log line\na repeated log line\n";
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert_eq!(output.stderr, b"disabled stderr\r\n\xff");
        assert_eq!(output.stdout, expected);
        assert_eq!(
            fs::read(sandbox.root.join("executions")).unwrap(),
            b"once\n"
        );
        sandbox.assert_single_record("pass", expected.len(), expected.len());
        assert_eq!(sandbox.stats()["total"]["tokens"]["measured_calls"], 0);
        assert_eq!(sandbox.stats()["total"]["tokens"]["unmeasured_calls"], 1);
    }
}

#[test]
fn uninitialized_scope_defaults_to_logs_without_creating_state() {
    let sandbox = Sandbox::new();
    let program = sandbox
        .script("printf 'a repeated log line\\na repeated log line\\na repeated log line\\n'");
    let output = sandbox.run(&program, &[], b"");
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.stdout, "a repeated log line ×3\n".as_bytes());
    assert!(!sandbox.home.join(".tessbit").exists());
}

#[test]
fn distinct_cargo_test_success_names_are_preserved() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["init"]);
    let program =
        sandbox.script("printf 'test alpha ... ok\\ntest beta ... ok\\ntest gamma ... ok\\n'");
    let output = sandbox.run(&program, &[], b"");
    let expected = b"test alpha ... ok\ntest beta ... ok\ntest gamma ... ok\n";
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.stdout, expected);
    sandbox.assert_single_record("logs", expected.len(), expected.len());
}

#[test]
fn non_utf8_stdout_is_byte_exact_even_when_prefix_is_repetitive() {
    let sandbox = Sandbox::new();
    let program = sandbox.script("printf 'a repeated log line\\na repeated log line\\377\\000\\n'");
    let output = sandbox.run(&program, &[], b"");
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"a repeated log line\na repeated log line\xff\x00\n"
    );
}

#[test]
fn corrupt_database_still_delivers_child_output_and_exit_code() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["init"]);
    fs::write(sandbox.home.join(".tessbit/tessbit.db"), b"corrupt").unwrap();
    let program = sandbox.script("printf 'line\\nline\\n'; printf 'err\\n' >&2; exit 3");
    let output = sandbox.run(&program, &[], b"");
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(output.stdout, "line ×2\n".as_bytes());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.lines().any(|line| line == "err"), "{stderr}");
    assert!(
        stderr.contains("tessbit: bit policy unavailable"),
        "{stderr}"
    );
}

#[test]
fn termination_signal_still_delivers_filtered_output_and_child_status() {
    let sandbox = Sandbox::new();
    let marker = sandbox.root.join("executions");
    let program =
        sandbox.script("printf 'first\\nfirst\\n'\n: > \"$TB_RUN_MARKER\"\nexec sleep 30");
    for signal in ["TERM", "INT", "HUP"] {
        let _ = fs::remove_file(&marker);
        let child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args([OsStr::new("run"), OsStr::new("--"), program.as_os_str()])
            .env_clear()
            .env("HOME", &sandbox.home)
            .env("PATH", "/usr/bin:/bin")
            .env("TB_RUN_MARKER", &marker)
            .current_dir(&sandbox.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !marker.exists() {
            assert!(std::time::Instant::now() < deadline, "child never started");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let kill = Command::new("kill")
            .args([format!("-{signal}"), child.id().to_string()])
            .status()
            .unwrap();
        assert!(kill.success());
        let output = child.wait_with_output().unwrap();
        let number = match signal {
            "TERM" => 15,
            "INT" => 2,
            _ => 1,
        };
        assert_eq!(
            output.status.code(),
            Some(128 + number),
            "{signal}: {output:?}"
        );
        assert_eq!(output.stdout, "first ×2\n".as_bytes(), "{signal}");
    }
}

#[test]
fn non_executable_program_returns_126() {
    let sandbox = Sandbox::new();
    let program = sandbox.script("echo never");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
    let output = sandbox.run(&program, &[], b"");
    assert_eq!(output.status.code(), Some(126), "{output:?}");
    assert!(output.stdout.is_empty());
}
