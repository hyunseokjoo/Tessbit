#![cfg(unix)]
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

fn run(input: &str, code: u8) -> (Output, Option<Vec<u8>>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tessbit-pytest-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new("bash")
        .args([
            "-o",
            "pipefail",
            "-c",
            r#"{ cat; exit "$2"; } | "$1" summarize pytest --keep full.log"#,
            "test",
            env!("CARGO_BIN_EXE_tessbit"),
            &code.to_string(),
        ])
        .current_dir(&dir)
        .env("HOME", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    let original = dir.join("full.log");
    let original = original.exists().then(|| fs::read(original).unwrap());
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(result.status.code(), Some(i32::from(code)));
    assert!(result.stderr.is_empty());
    (result, original)
}

fn passes() -> String {
    (0..30)
        .map(|i| format!("tests/test_api.py::test_param[{i}] PASSED\n"))
        .collect()
}

#[test]
fn complete_success_and_uncertain_output() {
    let input = format!(
        "===== test session starts =====\ncollected 30 items\n\n{}===== 30 passed in 0.01s =====\n",
        passes()
    );
    let (result, original) = run(&input, 0);
    assert_eq!(
        result.stdout,
        b"30 passed\n[33 omitted | cat -- full.log]\n"
    );
    assert_eq!(original.unwrap(), input.as_bytes());
    for malformed in [
        input.replace("30 passed", "3 passed"),
        input.replace(" PASSED", " warning: cache unavailable PASSED"),
        input.replacen("PASSED", "\x1b[32mPASSED\x1b[0m", 1),
        input.replace(
            "===== 30 passed",
            "a.py::test_extra FAILED\n===== 30 passed",
        ),
        input.split_once("===== 30 passed").unwrap().0.to_owned(),
    ] {
        let (out, file) = run(&malformed, 2);
        assert_eq!(out.stdout, malformed.as_bytes());
        assert!(file.is_none());
    }
}

#[test]
fn keeps_the_diagnostic_warning_count_and_failing_status() {
    let rows = passes();
    let input = format!(
        "============================= test session starts ==============================\n\
         collected 31 items\n\n{rows}tests/test_api.py::test_empty FAILED\n\n\
         ================ FAILURES ================\n\
         ________________ test_empty ________________\nE   AssertionError: missing uid\n\
         tests/test_api.py:42: AssertionError\n================ short test summary info ================\n\
         FAILED tests/test_api.py::test_empty - AssertionError: missing uid\n\
         ================= 1 failed, 30 passed, 2 warnings in 0.20s =================\n"
    );
    let (result, original) = run(&input, 1);
    assert_eq!(original.unwrap(), input.as_bytes());
    let text = String::from_utf8(result.stdout).unwrap();
    assert_eq!(
        text,
        "tests/test_api.py::test_empty FAILED\n________________ test_empty ________________\n\
         E   AssertionError: missing uid\ntests/test_api.py:42: AssertionError\n\
         1 failed, 30 passed, 2 warnings\n[37 omitted | cat -- full.log]\n"
    );
    assert!(tessbit::count_tokens(&input).unwrap() - tessbit::count_tokens(&text).unwrap() >= 421);
}

// Real `pytest 9.0.3 -v` output piped to a file (paths shortened): collecting
// prefix, skip and xfail reasons, parametrized passes and a warnings summary.
const REAL_V: &str = r#"============================= test session starts ==============================
platform darwin -- Python 3.12.10, pytest-9.0.3, pluggy-1.6.0 -- /usr/bin/python3
rootdir: /work
collecting ... collected 33 items

test_api.py::test_param[0] PASSED                                        [  3%]
test_api.py::test_param[1] PASSED                                        [  6%]
test_api.py::test_param[2] PASSED                                        [  9%]
test_api.py::test_param[3] PASSED                                        [ 12%]
test_api.py::test_param[4] PASSED                                        [ 15%]
test_api.py::test_param[5] PASSED                                        [ 18%]
test_api.py::test_param[6] PASSED                                        [ 21%]
test_api.py::test_param[7] PASSED                                        [ 24%]
test_api.py::test_param[8] PASSED                                        [ 27%]
test_api.py::test_param[9] PASSED                                        [ 30%]
test_api.py::test_param[10] PASSED                                       [ 33%]
test_api.py::test_param[11] PASSED                                       [ 36%]
test_api.py::test_param[12] PASSED                                       [ 39%]
test_api.py::test_param[13] PASSED                                       [ 42%]
test_api.py::test_param[14] PASSED                                       [ 45%]
test_api.py::test_param[15] PASSED                                       [ 48%]
test_api.py::test_param[16] PASSED                                       [ 51%]
test_api.py::test_param[17] PASSED                                       [ 54%]
test_api.py::test_param[18] PASSED                                       [ 57%]
test_api.py::test_param[19] PASSED                                       [ 60%]
test_api.py::test_param[20] PASSED                                       [ 63%]
test_api.py::test_param[21] PASSED                                       [ 66%]
test_api.py::test_param[22] PASSED                                       [ 69%]
test_api.py::test_param[23] PASSED                                       [ 72%]
test_api.py::test_param[24] PASSED                                       [ 75%]
test_api.py::test_param[25] PASSED                                       [ 78%]
test_api.py::test_param[26] PASSED                                       [ 81%]
test_api.py::test_param[27] PASSED                                       [ 84%]
test_api.py::test_param[28] PASSED                                       [ 87%]
test_api.py::test_param[29] PASSED                                       [ 90%]
test_api.py::test_skip SKIPPED (slow)                                    [ 93%]
test_api.py::test_xf XFAIL (known)                                       [ 96%]
test_api.py::test_empty FAILED                                           [100%]

=================================== FAILURES ===================================
__________________________________ test_empty __________________________________

    def test_empty():
        uid = None
>       assert uid, "missing uid"
E       AssertionError: missing uid
E       assert None

test_api.py:18: AssertionError
=============================== warnings summary ===============================
test_api.py::test_param[0]
test_api.py::test_param[1]
  /work/test_api.py:5: DeprecationWarning: old api
    warnings.warn("old api", DeprecationWarning) if i < 2 else None

-- Docs: https://docs.pytest.org/en/stable/how-to/capture-warnings.html
=========================== short test summary info ============================
FAILED test_api.py::test_empty - AssertionError: missing uid
======== 1 failed, 30 passed, 1 skipped, 1 xfailed, 2 warnings in 0.03s ========
"#;

#[test]
fn real_verbose_run_with_reasons_and_warnings() {
    let (result, original) = run(REAL_V, 1);
    assert_eq!(original.unwrap(), REAL_V.as_bytes());
    let text = String::from_utf8(result.stdout).unwrap();
    for kept in [
        "test_api.py::test_skip SKIPPED (slow)",
        "test_api.py::test_xf XFAIL (known)",
        "FAILED test_api.py::test_empty\ntest_api.py:18 > assert uid, \"missing uid\"\nE AssertionError: missing uid\n",
        "1 failed, 30 passed, 1 skipped, 1 xfailed, 2 warnings (2× test_api.py:5 DeprecationWarning)\n",
    ] {
        assert!(text.contains(kept), "{kept}");
    }
    assert!(!text.contains("PASSED"));
    // Session header, progress columns and the docs link stay in full.log only.
    for dropped in [
        "platform ",
        "rootdir: ",
        "%]",
        "-- Docs:",
        "E       ",
        "____",
        "====",
    ] {
        assert!(!text.contains(dropped), "{dropped}: {text}");
    }
    assert!(
        text.starts_with("test_api.py::test_skip SKIPPED (slow)\n"),
        "{text}"
    );
    assert!(text.ends_with(" omitted | cat -- full.log]\n"));
    assert!(
        tessbit::count_tokens(&text).unwrap() * 3 < tessbit::count_tokens(REAL_V).unwrap(),
        "{text}"
    );
}

// Real `pytest 9.2.0 -v` output (paths shortened): four failures in two files,
// one parametrized id with a space, and warnings at three source lines, one of
// them repeated four times with different messages.
#[test]
fn real_failures_in_two_files_become_short_tracebacks() {
    let input = include_str!("fixtures/pytest/two-files.log");
    let (result, original) = run(input, 1);
    assert_eq!(original.unwrap(), input.as_bytes());
    let text = String::from_utf8(result.stdout).unwrap();
    assert_eq!(
        text,
        "tests/test_api.py::test_skip SKIPPED (slow)\n\
         tests/test_api.py::test_xf XFAIL (known)\n\
         FAILED tests/test_api.py::test_empty\n\
         tests/test_api.py:18 > assert \"uid\" in record, \"missing uid\"\n\
         E AssertionError: missing uid\n\
         FAILED tests/test_db.py::test_lookup[e-3]\n\
         tests/test_db.py:11 > assert val < 3, f\"too big: {name}\"\n\
         E AssertionError: too big: e\n\
         FAILED tests/test_db.py::test_raises\n\
         tests/test_db.py:15 > value = d[\"missing\"]\n\
         E KeyError: 'missing'\n\
         FAILED tests/test_db.py::test_multiline\n\
         tests/test_db.py:19 > assert [1, 2, 3] == [1, 2, 4]\n\
         E AssertionError: assert [1, 2, 3] == [1, 2, 4]\n\
         4 failed, 32 passed, 1 skipped, 1 xfailed, 10 warnings \
         (4× tests/test_api.py:10 DeprecationWarning, 3× tests/test_api.py:12 UserWarning, \
         3× tests/test_db.py:5 RuntimeWarning)\n\
         [113 omitted | cat -- full.log]\n"
    );
}

// Real `pytest 9.2.0 -vv` and `CI=1 pytest -v` output (paths shortened): both
// print the whole message under each summary entry, blank lines included.
// Such an entry stays whole; dropping only its first line would leave
// `tail detail` under the next test.
#[test]
fn real_multi_line_summary_entries_with_blank_lines_stay_whole() {
    for input in [
        include_str!("fixtures/pytest/blank-lines-vv.log"),
        include_str!("fixtures/pytest/blank-lines-ci.log"),
    ] {
        let (result, original) = run(input, 1);
        assert_eq!(original.unwrap(), input.as_bytes());
        let text = String::from_utf8(result.stdout).unwrap();
        assert_eq!(
            text,
            "FAILED test_blank.py::test_a\n\
             test_blank.py:4 > pytest.fail(\"head\\n\\ntail detail\")\n\
             E Failed: head\nE tail detail\n\
             FAILED test_blank.py::test_two\n\
             test_blank.py:7 > pytest.fail(\"top\\n\\n\\nbottom detail\")\n\
             E Failed: top\nE bottom detail\n\
             FAILED test_blank.py::test_b\n\
             test_blank.py:10 > raise ValueError(\"other\")\n\
             E ValueError: other\n\
             FAILED test_blank.py::test_a - Failed: head\ntail detail\n\
             FAILED test_blank.py::test_two - Failed: top\nbottom detail\n\
             3 failed, 1 passed\n[31 omitted | cat -- full.log]\n",
            "{text}"
        );
    }
}
