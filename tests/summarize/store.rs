use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-summary-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for dir in ["a", "b", "config"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self(root)
    }

    fn call(&self, dir: &str, args: &[&str], input: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .current_dir(self.0.join(dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn ok(&self, dir: &str, args: &[&str], input: &[u8]) -> Output {
        let out = self.call(dir, args, input);
        assert!(out.status.success(), "{out:?}");
        out
    }

    fn stored(&self, dir: &str) -> String {
        let out = self.ok(dir, &["stats", "--json"], b"");
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn heartbeat_log() -> Vec<u8> {
    let mut log = String::from("작업 시작\r\n");
    for second in 0..240 {
        log.push_str(&format!(
            "2026-12-19T10:{:02}:{:02} worker 7 heartbeat ok\r\n",
            second / 60,
            second % 60
        ));
    }
    log.push_str("작업 끝, 마지막 행에는 개행이 없다");
    log.into_bytes()
}

fn reference(stdout: &[u8]) -> String {
    let text = std::str::from_utf8(stdout).unwrap();
    let footer = text.lines().last().unwrap();
    let reference = footer
        .rsplit_once("| tessbit recall ")
        .unwrap()
        .1
        .strip_suffix(']')
        .unwrap();
    assert_eq!(reference.len(), 17, "{footer}");
    assert!(reference.starts_with("orig_"));
    reference.to_owned()
}

#[test]
fn stored_summary_recalls_the_exact_original_in_another_process() {
    let fixture = Fixture::new();
    fixture.ok("a", &["init"], b"");
    fixture.ok("b", &["init"], b"");
    let log = heartbeat_log();
    for args in [
        &["summarize", "--store", "logs"][..],
        &["summarize", "--store", "logs", "--pipeline"],
    ] {
        let out = fixture.ok("a", args, &log);
        assert!(out.stdout.len() < log.len() / 4, "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        let reference = reference(&out.stdout);
        let back = fixture.ok("a", &["recall", &reference], b"");
        assert_eq!(back.stdout, log);
        let other = fixture.call("b", &["recall", &reference], b"");
        assert!(!other.status.success());
        assert!(other.stdout.is_empty());
    }
    let stats = fixture.stored("a");
    assert!(stats.contains("\"mode\":\"summary-logs\""), "{stats}");
    assert!(stats.contains("\"calls\":2"), "{stats}");
}

#[test]
fn without_a_store_or_a_gain_the_output_is_the_logs_filter() {
    let fixture = Fixture::new();
    let log = heartbeat_log();
    let logs = fixture.ok("a", &["filter", "--mode", "logs"], &log).stdout;
    let out = fixture.ok("a", &["summarize", "--store", "logs"], &log);
    assert_eq!(out.stdout, logs);
    assert_eq!(
        out.stderr,
        b"tessbit: original storage unavailable; returned logs output\n"
    );
    let quiet = fixture.ok("a", &["summarize", "--store", "logs", "--pipeline"], &log);
    assert_eq!(quiet.stdout, logs);
    assert!(quiet.stderr.is_empty());

    fixture.ok("a", &["init"], b"");
    let plain = "one line\r\n두 번째 줄";
    let out = fixture.ok("a", &["summarize", "--store", "logs"], plain.as_bytes());
    assert_eq!(out.stdout, plain.as_bytes());
    assert!(out.stderr.is_empty());
    let stats = fixture.stored("a");
    assert!(stats.contains("\"mode\":\"logs\""), "{stats}");
    assert!(!stats.contains("summary-logs"), "{stats}");
}

#[test]
fn a_recall_command_in_the_body_is_not_the_footer_reference() {
    let fixture = Fixture::new();
    fixture.ok("a", &["init"], b"");
    let first = "tessbit recall orig_000000000000";
    let input = format!("{first}\n{}", "same line\n".repeat(400));
    let out = fixture.ok("a", &["summarize", "--store", "logs"], input.as_bytes());
    let text = std::str::from_utf8(&out.stdout).unwrap();
    assert_eq!(text.lines().next(), Some(first));
    let reference = reference(&out.stdout);
    assert_ne!(reference, "orig_000000000000");
    let back = fixture.ok("a", &["recall", &reference], b"");
    assert_eq!(back.stdout, input.as_bytes());
}

#[test]
fn json_without_a_store_keeps_every_value_and_the_smaller_output() {
    let fixture = Fixture::new();
    let item = r#"{"name":"sample","sha":"0123456789abcdef","owner":{"login":"sample","id":7}}"#;
    let row = format!(r#"{{"first":{item},"second":{item},"third":{item}}}"#);
    let args = ["summarize", "--store", "json"];
    let same = r#"{"$same":"/first"}"#;
    let folded = format!(r#"{{"first":{item},"second":{same},"third":{same}}}"#);
    let out = fixture.ok("a", &args, row.as_bytes());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), folded);
    assert!(out.stderr.is_empty());

    let noisy = format!("{}{row}\n", "same line\n".repeat(400));
    let logs = fixture.ok("a", &["filter", "--mode", "logs"], noisy.as_bytes());
    let out = fixture.ok("a", &args, noisy.as_bytes());
    assert_eq!(out.stdout, logs.stdout);

    let long = format!(
        "[{row},\"{}\",\"{}\"]",
        "long text ".repeat(90),
        "more text ".repeat(90)
    );
    let out = fixture.ok("a", &args, long.as_bytes());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        long.replace(&row, &folded.replace("/first", "/0/first"))
    );
    assert_eq!(
        out.stderr,
        b"tessbit: original storage unavailable; returned summary-json output\n"
    );
}

#[test]
fn store_flags_are_exact() {
    let fixture = Fixture::new();
    for args in [
        &["summarize", "--store", "logs", "--pipeline", "--pipeline"][..],
        &["summarize", "--store", "logs", "extra"],
        &["summarize", "--store", "nope"],
    ] {
        let out = fixture.call("a", args, b"");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
    }
    let log = heartbeat_log();
    assert_eq!(
        fixture.ok("a", &["summarize", "logs", "--store", "--pipeline"], &log),
        fixture.ok("a", &["summarize", "--store", "logs", "--pipeline"], &log)
    );
}
