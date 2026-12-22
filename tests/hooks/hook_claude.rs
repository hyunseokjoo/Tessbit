use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Sandbox {
    root: PathBuf,
    home: PathBuf,
    project: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-hook-claude-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let home = root.join("home");
        let project = root.join("project");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&project).unwrap();
        Self {
            root,
            home,
            project,
        }
    }

    fn invoke(&self, args: &[&str], input: &[u8]) -> Output {
        let output = self.call(args, input);
        assert!(output.stderr.is_empty(), "{args:?}: {:?}", output.stderr);
        output
    }

    fn call(&self, args: &[&str], input: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env("XDG_STATE_HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.home)
            .env("APPDATA", &self.home)
            .env("LOCALAPPDATA", &self.home)
            .env("RUST_TEST_THREADS", "1")
            .current_dir(&self.project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {:?}",
            output.stderr
        );
        output
    }

    fn hook(&self, input: &[u8]) -> Vec<u8> {
        self.invoke(&["hook", "claude"], input).stdout
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn event() -> Value {
    json!({
        "session_id": "synthetic-session", "transcript_path": "/synthetic/not-readable.jsonl",
        "cwd": "/synthetic/not-a-real-directory", "permission_mode": "default",
        "hook_event_name": "PostToolUse", "tool_name": "Bash",
        "tool_use_id": "synthetic-tool",
        "tool_input": {"command": "touch NEVER_EXECUTED"},
        "tool_response": {
            "stdout": "repeated build line\n".repeat(5),
            "stderr": "error: keep this diagnostic\n", "interrupted": false,
            "isImage": false, "exitCode": 1, "exit_code": 1, "signal": null,
            "future": {"nested": [{"stdout": "unchanged", "stderr": "unchanged"}]}
        }
    })
}

fn assert_replacement(output: &[u8], input: &Value) {
    let actual: Value = serde_json::from_slice(output).unwrap();
    let mut expected = input["tool_response"].clone();
    expected["stdout"] = json!("repeated build line ×5\n");
    assert_eq!(
        actual,
        json!({
            "hookSpecificOutput": {"hookEventName": "PostToolUse", "updatedToolOutput": expected}
        })
    );
}

#[test]
fn synthetic_bash_stdout_is_replaced_without_initializing_or_executing() {
    let sandbox = Sandbox::new();
    let input = event();
    assert_replacement(&sandbox.hook(&serde_json::to_vec(&input).unwrap()), &input);
    assert!(!sandbox.project.join("NEVER_EXECUTED").exists());
    assert_eq!(fs::read_dir(&sandbox.home).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&sandbox.project).unwrap().count(), 0);
}

#[test]
fn other_events_tools_images_and_unsupported_results_exit_zero_without_instructions() {
    let sandbox = Sandbox::new();
    for (field, value) in [
        ("hook_event_name", json!("PostToolUseFailure")),
        ("tool_name", json!("Read")),
        ("tool_name", json!("mcp__example__Bash")),
        ("tool_response", json!("raw output")),
        ("tool_response", Value::Null),
    ] {
        let mut input = event();
        input[field] = value;
        assert!(
            sandbox
                .hook(&serde_json::to_vec(&input).unwrap())
                .is_empty()
        );
    }
    for (field, value) in [
        ("isImage", json!(true)),
        ("isImage", json!("false")),
        ("interrupted", json!(0)),
        ("stdout", json!({"text": "unsupported"})),
        ("stdout", json!("\0binary")),
        ("stderr", Value::Null),
        ("persistedOutputPath", json!("/synthetic/output.txt")),
        ("stdout", json!("no repeated lines\n")),
        ("stdout", json!("")),
    ] {
        let mut input = event();
        input["tool_response"][field] = value;
        assert!(
            sandbox
                .hook(&serde_json::to_vec(&input).unwrap())
                .is_empty()
        );
    }
    assert_eq!(fs::read_dir(&sandbox.home).unwrap().count(), 0);
}

#[test]
fn malformed_stdin_exits_zero_without_instructions() {
    let sandbox = Sandbox::new();
    for bytes in [
        &b""[..],
        b"{",
        b"null",
        b"[]",
        b"{} {}",
        b"\xff",
        b"{\"tool_response\":{}}",
    ] {
        assert!(sandbox.hook(bytes).is_empty());
    }
    assert_eq!(fs::read_dir(&sandbox.home).unwrap().count(), 0);
}

#[test]
fn current_scope_logs_policy_survives_processes_and_only_replacements_are_recorded() {
    let mut sandbox = Sandbox::new();
    sandbox.invoke(&["init"], b"");
    sandbox.invoke(&["bit", "disable", "compression.logs"], b"");
    let calls = |sandbox: &Sandbox| {
        let stats: Value =
            serde_json::from_slice(&sandbox.invoke(&["stats", "--json"], b"").stdout).unwrap();
        stats["total"]["calls"].as_u64().unwrap()
    };
    let input = event();
    let bytes = serde_json::to_vec(&input).unwrap();
    for _ in 0..2 {
        assert!(sandbox.hook(&bytes).is_empty());
    }
    assert_eq!(calls(&sandbox), 0);

    let original_project = sandbox.project.clone();
    sandbox.project = sandbox.root.join("other-project");
    fs::create_dir(&sandbox.project).unwrap();
    assert_replacement(&sandbox.hook(&bytes), &input);
    sandbox.project = original_project;
    assert!(sandbox.hook(&bytes).is_empty());
    assert_eq!(calls(&sandbox), 0);

    sandbox.invoke(&["bit", "enable", "compression.logs"], b"");
    assert_replacement(&sandbox.hook(&bytes), &input);
    let stats: Value =
        serde_json::from_slice(&sandbox.invoke(&["stats", "--json"], b"").stdout).unwrap();
    assert_eq!(stats["total"]["calls"], 1, "{stats}");
    let stdout = input["tool_response"]["stdout"].as_str().unwrap();
    assert_eq!(stats["total"]["input_bytes"], stdout.len(), "{stats}");
    assert_eq!(stats["filters"][0]["mode"], "logs", "{stats}");
    let mut read = input.clone();
    read["tool_name"] = json!("Read");
    assert!(sandbox.hook(&serde_json::to_vec(&read).unwrap()).is_empty());
    let mut unique = input.clone();
    unique["tool_response"]["stdout"] = json!("one\ntwo\n");
    assert!(
        sandbox
            .hook(&serde_json::to_vec(&unique).unwrap())
            .is_empty()
    );
    assert_eq!(calls(&sandbox), 1);
    assert!(!sandbox.project.join("NEVER_EXECUTED").exists());
}

#[test]
fn a_broken_database_keeps_the_replacement_and_exit_zero() {
    let sandbox = Sandbox::new();
    sandbox.invoke(&["init"], b"");
    fs::write(sandbox.home.join(".tessbit/tessbit.db"), b"corrupt").unwrap();
    let input = event();
    let output = sandbox.call(&["hook", "claude"], &serde_json::to_vec(&input).unwrap());
    assert_replacement(&output.stdout, &input);
    assert!(String::from_utf8_lossy(&output.stderr).contains("statistics unavailable"));
}

#[test]
fn every_command_line_reaches_claude_code_exactly_as_written() {
    let sandbox = Sandbox::new();
    sandbox.invoke(&["init"], b"");
    for command in [
        "ls -la",
        "ls -l | head -3",
        "echo a && ls -la sub",
        "echo a; ls -lh",
        "ls -lr; echo a",
        "ls -lk 2>&1",
        "ls -lq 2>/dev/null",
        "FOO=1 ls -lc",
        "time ls -la",
        "git status && git diff",
        "git log -3",
        "cargo test",
        "./job.sh \"a b\"",
        "sed -n '1,9p' F",
    ] {
        for args in [&["hook", "claude"][..], &["hook", "claude", "--store"]] {
            for session in [None, Some("s1")] {
                let mut input = json!({
                    "hook_event_name": "PreToolUse", "tool_name": "Bash",
                    "cwd": sandbox.project, "permission_mode": "default",
                    "tool_input": {"command": command, "description": "kept"}
                });
                if let Some(session) = session {
                    input["session_id"] = json!(session);
                }
                let output = sandbox.invoke(args, &serde_json::to_vec(&input).unwrap());
                assert_eq!(
                    String::from_utf8(output.stdout).unwrap(),
                    "",
                    "{args:?} {session:?} {command}"
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_failing_command_keeps_its_exit_code_and_is_counted_once() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new();
    sandbox.invoke(&["init"], b"");
    let script = sandbox.project.join("flaky.sh");
    fs::write(
        &script,
        "#!/bin/sh\nfor i in $(seq 30); do echo retrying connection to db; done\necho \"done $1\"\necho boom >&2\nexit 3\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let (ran, _) = pipeline(&sandbox, "/bin/bash", "./flaky.sh \"a b\"");
    assert_eq!(ran.status.code(), Some(3));
    assert_eq!(
        String::from_utf8(ran.stdout).unwrap(),
        "retrying connection to db ×30\ndone a b\nboom\n"
    );
    assert!(ran.stderr.is_empty());

    let mut post = event();
    post["tool_input"]["command"] = json!(format!(
        "set -o pipefail; ./flaky.sh 2>&1 | {} filter --mode logs --pipeline",
        env!("CARGO_BIN_EXE_tessbit")
    ));
    assert!(sandbox.hook(&serde_json::to_vec(&post).unwrap()).is_empty());

    let stats: Value =
        serde_json::from_slice(&sandbox.invoke(&["stats", "--json"], b"").stdout).unwrap();
    assert_eq!(stats["total"]["calls"], 1, "{stats}");
}

#[cfg(unix)]
#[test]
fn a_signalled_pipeline_still_delivers_filtered_output() {
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};
    let sandbox = Sandbox::new();
    let script = sandbox.project.join("hang.sh");
    fs::write(
        &script,
        "#!/bin/sh\necho retrying\necho retrying\necho retrying\nexec sleep 30\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let command = format!(
        "set -o pipefail; ./hang.sh 2>&1 | {} filter --mode logs --pipeline",
        env!("CARGO_BIN_EXE_tessbit")
    );
    let child = Command::new("/bin/bash")
        .args(["-c", &command])
        .env_clear()
        .env("HOME", &sandbox.home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&sandbox.project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !Command::new("pgrep")
        .args(["-g", &child.id().to_string(), "sleep"])
        .output()
        .unwrap()
        .status
        .success()
    {
        assert!(std::time::Instant::now() < deadline, "producer never slept");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    unsafe { libc::kill(-(child.id() as i32), libc::SIGTERM) };
    let output = finish(child);
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "retrying ×3\n");
    assert!(!output.status.success());
}

#[cfg(unix)]
fn script(dir: &std::path::Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn finish(mut child: Child) -> Output {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            panic!("timed out: {:?}", child.wait_with_output());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[cfg(unix)]
fn pipeline(sandbox: &Sandbox, shell: &str, command: &str) -> (Output, std::time::Duration) {
    use std::os::unix::process::CommandExt;
    let started = std::time::Instant::now();
    let child = Command::new(shell)
        .args([
            "-c",
            &format!(
                "set -o pipefail; {command} 2>&1 | {} filter --mode logs --pipeline",
                env!("CARGO_BIN_EXE_tessbit")
            ),
        ])
        .env_clear()
        .env("HOME", &sandbox.home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&sandbox.project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let output = finish(child);
    (output, started.elapsed())
}

#[cfg(unix)]
#[test]
fn a_background_child_does_not_hold_the_call_open() {
    let sandbox = Sandbox::new();
    script(
        &sandbox.project,
        "bgsrv.sh",
        "#!/bin/sh\n(sleep 1; while :; do echo tick; sleep 0.1; done) &\necho \"pid=$!\"\necho 'server started'\nexit 5\n",
    );
    for shell in ["/bin/bash", "/bin/zsh"] {
        if !std::path::Path::new(shell).exists() {
            continue;
        }
        let (output, elapsed) = pipeline(&sandbox, shell, "./bgsrv.sh");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let pid: i32 = stdout
            .lines()
            .find_map(|line| line.strip_prefix("pid="))
            .unwrap()
            .parse()
            .unwrap();
        assert!(stdout.ends_with("server started\n"), "{shell}: {stdout}");
        assert_eq!(output.status.code(), Some(5), "{shell}");
        assert!(elapsed.as_secs() < 30, "{shell}: {elapsed:?}");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "{shell}: writer died");
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

#[cfg(unix)]
#[test]
fn stdout_and_stderr_keep_their_order() {
    let sandbox = Sandbox::new();
    script(
        &sandbox.project,
        "mixed.sh",
        "#!/bin/sh\necho 1; echo 2 >&2; echo 3; echo 4 >&2; echo 5\nexit 4\n",
    );
    let (output, _) = pipeline(&sandbox, "/bin/bash", "./mixed.sh");
    assert_eq!(output.stdout, b"1\n2\n3\n4\n5\n");
    assert_eq!(output.status.code(), Some(4));
}

#[cfg(unix)]
#[test]
fn a_chatty_background_child_does_not_hold_the_call_open() {
    let sandbox = Sandbox::new();
    script(
        &sandbox.project,
        "chatty.sh",
        "#!/bin/sh\n(while :; do echo tick; sleep 0.05; done) &\necho \"pid=$!\"\nsleep 0.3\necho started\n",
    );
    let (output, elapsed) = pipeline(&sandbox, "/bin/bash", "./chatty.sh");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let pid: i32 = stdout
        .lines()
        .find_map(|line| line.strip_prefix("pid="))
        .unwrap()
        .parse()
        .unwrap();
    assert!(stdout.contains("started\n"), "{stdout}");
    assert_eq!(output.status.code(), Some(0));
    assert!(elapsed.as_secs() < 20, "{elapsed:?}");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "writer died");
    unsafe { libc::kill(pid, libc::SIGKILL) };
}

#[cfg(unix)]
#[test]
fn an_unusable_store_adds_nothing_to_a_wrapped_result() {
    let sandbox = Sandbox::new();
    sandbox.invoke(&["init"], b"");
    fs::write(sandbox.home.join(".tessbit/tessbit.db"), b"corrupt").unwrap();
    script(
        &sandbox.project,
        "rep.sh",
        "#!/bin/sh\nfor i in 1 2 3; do echo retrying connection; done\nexit 2\n",
    );
    let (output, _) = pipeline(&sandbox, "/bin/bash", "./rep.sh");
    assert_eq!(output.stdout, "retrying connection ×3\n".as_bytes());
    assert!(
        output.stderr.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn output_written_before_a_background_child_is_kept_whole() {
    let sandbox = Sandbox::new();
    script(
        &sandbox.project,
        "bgrep.sh",
        "#!/bin/sh\nfor i in 1 2 3; do echo retrying connection; done\nsleep 1 &\nexit 3\n",
    );
    let (output, _) = pipeline(&sandbox, "/bin/bash", "./bgrep.sh");
    assert_eq!(output.stdout, "retrying connection ×3\n".as_bytes());
    assert_eq!(output.status.code(), Some(3));
}

#[cfg(unix)]
#[test]
fn a_program_that_writes_the_input_itself_can_pause() {
    use std::os::unix::process::CommandExt;
    const WRITER: &str = r#"
        use Socket;
        use POSIX "mkfifo";
        my ($r, $w);
        my $kind = shift;
        if ($kind eq "pipe") { pipe($r, $w) }
        elsif ($kind eq "socket") { socketpair($r, $w, AF_UNIX, SOCK_STREAM, 0) }
        else { mkfifo("fifo", 0600) or die }
        if (!fork) {
            if ($r) { close $w; open(STDIN, "<&", $r) } else { open(STDIN, "<", "fifo") }
            exec @ARGV;
        }
        if ($r) { close $r } else { open($w, ">", "fifo") }
        syswrite $w, "first\n";
        select(undef, undef, undef, 0.6);
        syswrite $w, "second\n";
        close $w;
        wait;
        exit($? >> 8);
    "#;
    let sandbox = Sandbox::new();
    sandbox.invoke(&["--version"], b"");
    let tessbit = env!("CARGO_BIN_EXE_tessbit");
    let direct = [tessbit, "filter", "--pipeline"];
    let nested = [
        "/bin/sh",
        "-c",
        "\"$0\" filter --pipeline; exit $?",
        tessbit,
    ];
    for (kind, args) in [
        ("pipe", &direct[..]),
        ("pipe", &nested[..]),
        ("socket", &direct[..]),
        ("fifo", &direct[..]),
    ] {
        let child = Command::new("perl")
            .args(["-e", WRITER, kind])
            .args(args)
            .env_clear()
            .env("HOME", &sandbox.home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&sandbox.project)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let output = finish(child);
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout, "first\nsecond\n", "{kind} {args:?}");
        assert_eq!(output.status.code(), Some(0), "{kind} {args:?}");
    }
}
