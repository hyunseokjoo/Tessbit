use serde_json::Value;
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

fn executable() -> &'static Path {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let build = Command::new(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "--offline",
                "--example",
                "filter_eval",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        String::from_utf8(build.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find_map(|message| {
                (message["reason"] == "compiler-artifact"
                    && message["target"]["name"] == "filter_eval")
                    .then(|| message["executable"].as_str().map(PathBuf::from))
                    .flatten()
            })
            .expect("cargo must report the example executable")
    })
}

fn invoke(args: &[&OsStr]) -> Output {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let root = std::env::temp_dir().join(format!(
        "tessbit-filter-eval-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let home = root.join("home");
    let work = root.join("work");
    fs::create_dir_all(home.join(".tessbit")).unwrap();
    fs::create_dir(&work).unwrap();
    let db = home.join(".tessbit/tessbit.db");
    let history = work.join("history.jsonl");
    fs::write(&db, b"user database must never be opened").unwrap();
    fs::write(&history, b"private actual work history").unwrap();

    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("/usr/bin/sandbox-exec");
        let profile = format!(
            "(version 1)(allow default)(deny network*)(deny process-fork)\
             (deny file-read* file-write* (subpath {:?}) (subpath {:?}))",
            home.to_str().unwrap(),
            work.to_str().unwrap()
        );
        command.args(["-p", &profile]).arg(executable());
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new(executable());

    let output = command
        .args(args)
        .env_clear()
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .env("XDG_STATE_HOME", &home)
        .env("XDG_CACHE_HOME", &home)
        .env("APPDATA", &home)
        .env("LOCALAPPDATA", &home)
        .env("PATH", &work)
        .current_dir(&work)
        .output()
        .unwrap();
    assert_eq!(
        fs::read(&db).unwrap(),
        b"user database must never be opened"
    );
    assert_eq!(fs::read(&history).unwrap(), b"private actual work history");
    assert_eq!(fs::read_dir(&work).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
    assert_eq!(fs::read_dir(home.join(".tessbit")).unwrap().count(), 1);
    fs::remove_dir_all(root).unwrap();
    output
}

fn json(output: &Output, expected_code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(expected_code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn fixed_examples_repeat_identically_except_for_timing_in_isolation() {
    let mut first = json(&invoke(&[]), 0);
    let mut second = json(&invoke(&[]), 0);
    assert_eq!(first["tokenizer"], tessbit::TOKENIZER);
    assert_eq!(first["tokenizer_version"], tessbit::TOKENIZER_VERSION);
    assert_eq!(first["schema_version"], 1);
    for report in [&mut first, &mut second] {
        let results = report["results"].as_array_mut().unwrap();
        assert_eq!(results.len(), 10);
        for pair in results.chunks_mut(2) {
            assert_eq!(pair[0]["mode"], "pass");
            assert_eq!(pair[0]["example_id"], pair[1]["example_id"]);
            for row in pair {
                assert_eq!(row["tokens"]["status"], "measured");
                assert_eq!(row["missing_required_ids"], serde_json::json!([]));
                assert_eq!(row["matches_expected_output"], true);
                assert_eq!(row["negative_control"], false);
                assert_eq!(row["timing"]["unit"], "ns");
                assert_eq!(row["timing"]["repetitions"], 100);
                assert!(
                    row["timing"]["p95"].as_u64().unwrap()
                        >= row["timing"]["p50"].as_u64().unwrap()
                );
                let tokens = &row["tokens"];
                assert_eq!(
                    tokens["output_tokens"],
                    tessbit::count_tokens(row["output"].as_str().unwrap()).unwrap()
                );
                assert_eq!(
                    tokens["saved_tokens"].as_i64().unwrap(),
                    tokens["input_tokens"].as_i64().unwrap()
                        - tokens["output_tokens"].as_i64().unwrap()
                );
                row["timing"].as_object_mut().unwrap().remove("p50");
                row["timing"].as_object_mut().unwrap().remove("p95");
            }
        }
    }
    assert_eq!(first, second);
}

#[test]
fn lossy_control_reports_the_real_missing_error_and_fails() {
    let report = json(&invoke(&["--negative-control".as_ref()]), 1);
    let rows = report["results"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0]["output"].as_str().unwrap().contains("E_CONN_042"));
    assert_eq!(rows[0]["missing_required_ids"], serde_json::json!([]));
    assert_eq!(rows[1]["mode"], "logs");
    assert_eq!(rows[1]["negative_control"], true);
    assert!(!rows[1]["output"].as_str().unwrap().contains("E_CONN_042"));
    assert_eq!(
        rows[1]["missing_required_ids"],
        serde_json::json!(["connection_error"])
    );
    assert_eq!(rows[1]["matches_expected_output"], false);
    assert_eq!(rows[1]["tokens"]["status"], "measured");
}

#[test]
fn invalid_arguments_have_a_usage_exit_code() {
    let output = invoke(&["--unknown".as_ref()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage: filter_eval"));
}

#[cfg(unix)]
#[test]
fn non_utf8_argument_has_a_usage_exit_code_without_panicking() {
    use std::os::unix::ffi::OsStrExt;

    let output = invoke(&[OsStr::from_bytes(&[0xff])]);
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{diagnostic}");
    assert!(output.stdout.is_empty());
    assert!(diagnostic.contains("usage: filter_eval [--negative-control]"));
    assert!(!diagnostic.contains("panicked"));
}
