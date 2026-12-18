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

const BASELINE: &str = include_str!("fixtures/task_cost_eval/baseline.jsonl");
const EXPERIMENT: &str = include_str!("fixtures/task_cost_eval/experiment.jsonl");

fn executable() -> &'static Path {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let build = Command::new(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "--offline",
                "--example",
                "task_cost_eval",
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
                    && message["target"]["name"] == "task_cost_eval")
                    .then(|| message["executable"].as_str().map(PathBuf::from))
                    .flatten()
            })
            .expect("cargo must report the example executable")
    })
}

struct Sandbox {
    root: PathBuf,
    baseline: PathBuf,
    experiment: PathBuf,
}

impl Sandbox {
    fn new(experiment: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-task-cost-eval-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("home/.tessbit")).unwrap();
        fs::create_dir(root.join("work")).unwrap();
        fs::create_dir(root.join("inputs")).unwrap();
        fs::write(
            root.join("home/.tessbit/tessbit.db"),
            b"private database sentinel",
        )
        .unwrap();
        fs::write(root.join("work/history.jsonl"), b"private history sentinel").unwrap();
        let result = Self {
            baseline: root.join("inputs/baseline.jsonl"),
            experiment: root.join("inputs/experiment.jsonl"),
            root,
        };
        fs::write(&result.baseline, BASELINE).unwrap();
        fs::write(&result.experiment, experiment).unwrap();
        result
    }

    fn run(&self, args: &[&OsStr]) -> Output {
        let home = self.root.join("home");
        let work = self.root.join("work");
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
            fs::read(home.join(".tessbit/tessbit.db")).unwrap(),
            b"private database sentinel"
        );
        assert_eq!(
            fs::read(work.join("history.jsonl")).unwrap(),
            b"private history sentinel"
        );
        assert_eq!(fs::read(&self.baseline).unwrap(), BASELINE.as_bytes());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        assert_eq!(fs::read_dir(home.join(".tessbit")).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&work).unwrap().count(), 1);
        output
    }

    fn compare(&self) -> Output {
        self.run(&[self.baseline.as_os_str(), self.experiment.as_os_str()])
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn assert_array_rejected(field: Option<&str>, array: Value, object_type: &str) {
    let mut rows = EXPERIMENT.lines();
    let mut first: Value = serde_json::from_str(rows.next().unwrap()).unwrap();
    if let Some(field) = field {
        first[field] = array;
    } else {
        first = array;
    }
    let input = format!("{first}\n{}\n", rows.collect::<Vec<_>>().join("\n"));
    let sandbox = Sandbox::new(&input);
    let output = sandbox.compare();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    for diagnostic in [
        "experiment.jsonl:1:",
        "invalid type: sequence",
        "a JSON object",
        object_type,
    ] {
        assert!(stderr.contains(diagnostic), "{stderr}");
    }
}

#[test]
fn row_array_is_rejected_without_a_report() {
    assert_array_rejected(
        None,
        serde_json::json!([
            "synthetic-b", "synthetic-model", "offline-fixture", 1, false, 2,
            {"input_tokens": 120, "cached_input_tokens": 20, "output_tokens": 10},
            {"input_tokens": 900, "output_tokens": 100},
            {"currency": "USD", "amount_micros": 1_000_000}
        ]),
        "Run",
    );
}

#[test]
fn provider_usage_array_is_rejected_without_a_report() {
    assert_array_rejected(
        Some("provider_usage"),
        serde_json::json!([120, 20, 10]),
        "Usage",
    );
}

#[test]
fn filter_tokens_array_is_rejected_without_a_report() {
    assert_array_rejected(
        Some("filter_tokens"),
        serde_json::json!([900, 100]),
        "FilterTokens",
    );
}

#[test]
fn billing_array_is_rejected_without_a_report() {
    assert_array_rejected(
        Some("billing"),
        serde_json::json!(["USD", 9_000_000]),
        "Billing",
    );
}

#[test]
fn duplicate_fields_are_rejected_at_every_object_boundary() {
    for (needle, replacement, field) in [
        (
            "\"task_id\":",
            "\"task_id\":\"duplicate\",\"task_id\":",
            "task_id",
        ),
        (
            "\"input_tokens\":",
            "\"input_tokens\":0,\"input_tokens\":",
            "input_tokens",
        ),
        (
            "\"filter_tokens\":{",
            "\"filter_tokens\":{\"output_tokens\":0,",
            "output_tokens",
        ),
        (
            "\"currency\":",
            "\"currency\":\"USD\",\"currency\":",
            "currency",
        ),
    ] {
        let sandbox = Sandbox::new(&EXPERIMENT.replacen(needle, replacement, 1));
        let output = sandbox.compare();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("duplicate field `{field}`")),
            "{stderr}"
        );
    }
}

#[test]
fn object_with_missing_amount_remains_unmeasured() {
    let input = EXPERIMENT
        .lines()
        .map(|line| {
            let mut row: Value = serde_json::from_str(line).unwrap();
            row["billing"]
                .as_object_mut()
                .unwrap()
                .remove("amount_micros");
            row.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let sandbox = Sandbox::new(&input);
    let output = sandbox.compare();
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["experiment"]["total_billed_micros"].is_null());
    assert_eq!(
        report["experiment"]["cost_per_success"]["status"],
        "unmeasured"
    );
    assert_eq!(
        report["experiment"]["cost_per_success"]["reason"],
        "missing_billing"
    );
}

#[test]
fn lower_output_can_cost_more_per_success_and_reruns_are_byte_identical() {
    let sandbox = Sandbox::new(EXPERIMENT);
    let first = sandbox.compare();
    let second = sandbox.compare();
    for output in [&first, &second] {
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
    }
    assert_eq!(first.stdout, second.stdout);
    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["currency"], "USD");
    for (
        condition,
        successes,
        rate,
        total,
        per_success,
        requeries,
        input,
        cache,
        output,
        filter_output,
    ) in [
        (
            "baseline",
            2,
            1.0,
            4_000_000,
            2_000_000.0,
            0,
            200,
            120,
            40,
            600,
        ),
        (
            "experiment",
            1,
            0.5,
            3_000_000,
            3_000_000.0,
            3,
            240,
            40,
            20,
            200,
        ),
    ] {
        let summary = &report[condition];
        assert_eq!(summary["tasks"], 2);
        assert_eq!(summary["successes"], successes);
        assert_eq!(summary["success_rate"], rate);
        assert_eq!(summary["total_billed_micros"], total);
        assert_eq!(summary["cost_per_success"]["status"], "measured");
        assert_eq!(summary["cost_per_success"]["amount_micros"], per_success);
        assert_eq!(summary["original_requeries"], requeries);
        assert_eq!(summary["provider_usage"]["input_tokens"], input);
        assert_eq!(summary["provider_usage"]["cached_input_tokens"], cache);
        assert_eq!(summary["provider_non_cached_input_tokens"], input - cache);
        assert_eq!(summary["provider_usage"]["output_tokens"], output);
        assert_eq!(summary["filter_tokens"]["input_tokens"], 1800);
        assert_eq!(summary["filter_tokens"]["output_tokens"], filter_output);
    }
    let reversed = EXPERIMENT.lines().rev().collect::<Vec<_>>().join("\n");
    fs::write(&sandbox.experiment, reversed).unwrap();
    let reordered = sandbox.compare();
    assert_eq!(reordered.status.code(), Some(0));
    assert_eq!(first.stdout, reordered.stdout);
}

#[test]
fn invalid_pairs_duplicates_currencies_and_json_fail_without_a_report() {
    for (experiment, diagnostic) in [
        (
            EXPERIMENT.replace("synthetic-a", "other"),
            "unmatched task pairs",
        ),
        (
            format!("{EXPERIMENT}{EXPERIMENT}"),
            "duplicate task identity",
        ),
        (EXPERIMENT.replace("USD", "EUR"), "mixed currencies"),
        ("not json".to_owned(), "experiment.jsonl:1:"),
        (String::new(), "experiment: no task runs"),
    ] {
        let sandbox = Sandbox::new(&experiment);
        let output = sandbox.compare();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(diagnostic), "{stderr}");
    }
}

#[test]
fn usage_and_missing_files_have_exit_code_two() {
    let sandbox = Sandbox::new(EXPERIMENT);
    let output = sandbox.run(&[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage: task_cost_eval"));
    let missing = sandbox.root.join("missing.jsonl");
    let output = sandbox.run(&[missing.as_os_str(), sandbox.experiment.as_os_str()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing.jsonl"));
}
