use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

fn invoke(args: &[&str], bytes: &[u8]) -> Output {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let home = std::env::temp_dir().join(format!(
        "tessbit-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&home).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
        .args(args)
        .env_clear()
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    fs::remove_dir(home).expect("CLI must not create state");
    output
}

fn check(args: &[&str], input: &[u8], expected: &[u8]) {
    let output = invoke(args, input);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, expected);
    assert!(output.stderr.is_empty());
}

#[test]
fn version_is_stable_without_initialization() {
    let home = std::env::temp_dir().join(format!("tessbit-version-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    for run in 1..=2 {
        let output = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .arg("--version")
            .env_clear()
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("XDG_CONFIG_HOME", &home)
            .env("XDG_DATA_HOME", &home)
            .env("XDG_STATE_HOME", &home)
            .env("XDG_CACHE_HOME", &home)
            .env("APPDATA", &home)
            .env("LOCALAPPDATA", &home)
            .current_dir(&home)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "run {run}");
        assert_eq!(
            output.stdout,
            concat!("tessbit ", env!("CARGO_PKG_VERSION"), "\n").as_bytes(),
            "run {run}"
        );
        assert!(output.stderr.is_empty(), "run {run}: {:?}", output.stderr);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0, "run {run}");
    }
    fs::remove_dir(home).unwrap();
}

#[test]
fn pass_is_byte_exact() {
    for data in [&b""[..], "한글\r\n끝".as_bytes(), b"\x00\xff\n"] {
        check(&["filter"], data, data);
        check(&["filter", "--mode", "pass"], data, data);
    }
}

#[test]
fn unknown_mode_prints_only_diagnostics() {
    let output = invoke(&["filter", "--mode", "unknown"], b"");
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let modes = tessbit::Mode::ALL.map(tessbit::Mode::name).join("|");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "Usage: tessbit --version | init [--agent claude|codex [--store]] | detach --agent claude|codex | status | memory add | memory search <query> | memory switch <name> | memory pin <id> | memory unpin | memory preview | usage import | stats [--daily] [--json] [--all] | audit [--days N] [--json] [--compare COMMIT|VERSION|TIME] | bit enable|disable NAME | filter [--mode {modes}] [--store | --session AGENT:ID [--label TEXT]] [--pipeline] [--cap] | filter --stderr --pipeline | recall <ref> | forget <ref> | run [--store] -- <program> [args...] | hook claude|codex [--store] | summarize <kind> --keep <new-file> | summarize --store <kind> [--pipeline] | gateway [--listen IP:PORT]\n"
        )
    );
}

#[test]
fn every_rejected_request_prints_the_same_usage() {
    let expected = invoke(&["filter", "--mode", "unknown"], b"");
    for args in [&[][..], &["help"], &["audit", "--compare"]] {
        assert_eq!(invoke(args, b""), expected, "{args:?}");
    }
}

#[test]
fn every_listed_mode_parses_back() {
    for mode in tessbit::Mode::ALL {
        assert_eq!(tessbit::Mode::parse(mode.name()), Some(mode));
        let output = invoke(&["filter", "--mode", mode.name()], b"x\n");
        assert_eq!(output.status.code(), Some(0), "{}", mode.name());
    }
}

#[test]
fn logs_keep_errors_and_fallback_on_invalid_utf8() {
    let log = "retrying connection\n";
    let input = format!("{}ERROR 42\n{}", log.repeat(10), log.repeat(3));
    let args = ["filter", "--mode", "logs"];
    check(
        &args,
        input.as_bytes(),
        "retrying connection ×10\nERROR 42\nretrying connection ×3\n".as_bytes(),
    );
    let mut invalid = input.into_bytes();
    invalid.push(0xff);
    check(&args, &invalid, &invalid);
}

#[test]
fn json_keeps_duplicate_keys_numbers_and_text() {
    let args = ["filter", "--mode", "json"];
    check(
        &args,
        r#"{ "a": "한 글", "a": 1.00E-2, "b": [ true, null ] }"#.as_bytes(),
        r#"{"a":"한 글","a":1.00E-2,"b":[true,null]}"#.as_bytes(),
    );
    check(&args, b"[ 1,", b"[ 1,");
}
