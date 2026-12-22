use std::io::Write;
use std::process::{Command, Stdio};
use tessbit::{Mode, count_tokens};

const CARGO: &str = include_str!("../fixtures/logs/cargo-test-results.log");
const PING: &str = include_str!("../fixtures/logs/ping.log");
const ROWS: &str = include_str!("../fixtures/logs/number-rows.log");

fn logs(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::Logs, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn template(line: &str) -> Option<(&str, usize)> {
    let (body, count) = line.trim_end_matches(['\r', '\n']).rsplit_once("  x")?;
    let count = count.parse().ok()?;
    let mut holes = body.split('{').skip(1).filter_map(|s| s.split_once('}'));
    holes
        .any(|(hole, _)| hole.is_empty() || hole.contains(".."))
        .then_some((body, count))
}

fn restore(output: &str) -> String {
    let mut restored = String::new();
    let mut lines = output.split_inclusive('\n');
    let newline = if output.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    while let Some(line) = lines.next() {
        let ending = &line[line.trim_end_matches(['\r', '\n']).len()..];
        if let Some((body, count)) = template(line) {
            for k in 0..count {
                let row = match body.contains("{}") {
                    true => lines.next().unwrap(),
                    false => ending,
                };
                let values = row.trim_end_matches(['\r', '\n']);
                let mut cells = values.split(' ');
                let mut rest = body;
                while let Some((literal, tail)) = rest.split_once('{') {
                    let (hole, tail) = tail.split_once('}').unwrap();
                    restored.push_str(literal);
                    match hole.split_once("..") {
                        Some((first, last)) => {
                            let first: u64 = first.parse().unwrap();
                            assert_eq!(first + count as u64 - 1, last.parse::<u64>().unwrap());
                            restored.push_str(&(first + k as u64).to_string());
                        }
                        None => restored.push_str(cells.next().unwrap()),
                    }
                    rest = tail;
                }
                assert!(cells.next().is_none_or(str::is_empty), "{row:?}");
                restored.push_str(rest);
                restored.push_str(&row[values.len()..]);
            }
            continue;
        }
        let body = line.trim_end_matches(['\r', '\n']);
        match body
            .rsplit_once(" ×")
            .and_then(|(body, count)| Some((body, count.parse::<usize>().ok()?)))
        {
            Some((body, count)) => {
                let middle = if ending.is_empty() { newline } else { ending };
                restored.push_str(&format!("{body}{middle}").repeat(count - 1));
                restored.push_str(&format!("{body}{ending}"));
            }
            None => restored.push_str(line),
        }
    }
    restored
}

#[test]
fn cargo_test_results_keep_every_number_in_under_a_third_of_the_tokens() {
    let output = logs(CARGO);
    assert_eq!(restore(&output), CARGO);
    let (before, after) = (count_tokens(CARGO).unwrap(), count_tokens(&output).unwrap());
    assert!(after * 10 <= before * 3, "{before} -> {after}\n{output}");
}

#[test]
fn ping_replies_become_one_template_and_twelve_values() {
    let output = logs(PING);
    let values: String = PING
        .lines()
        .filter_map(|line| Some(line.split_once("time=")?.1.strip_suffix(" ms")?.to_owned() + "\n"))
        .collect();
    assert_eq!(values.lines().count(), 12);
    let head = PING.lines().next().unwrap();
    let tail = &PING[PING.find("\n\n---").unwrap() + 1..];
    assert_eq!(
        output,
        format!(
            "{head}\n64 bytes from 127.0.0.1: icmp_seq={{0..11}} ttl=64 time={{}} ms  x12\n{values}{tail}"
        )
    );
    assert_eq!(restore(&output), PING);
}

#[test]
fn mixed_runs_fold_each_in_its_own_way() {
    let output = logs(ROWS);
    assert_eq!(
        output,
        "loading dataset\n\
         epoch {} step {} loss {} lr {}  x6\n\
         1 100 2.4031 0.001\n\
         1 200 1.9870 0.001\n\
         1 300 1.6402 0.001\n\
         2 100 1.6402 0.0005\n\
         2 100 1.6402 0.0005\n\
         2 200 1.20 0.0005\n\
         saving checkpoint\n\
         shard {7..11} of 12 uploaded  x5\n\
         frame {} rendered in {} ms  x4\n\
         007 31\n\
         008 29\n\
         009 30\n\
         010 31\n\
         retrying\n\
         retrying the upload ×2\n\
         done\n"
    );
    assert_eq!(restore(&output), ROWS);
}

#[test]
fn a_failed_result_breaks_the_run_and_stays_verbatim() {
    let row = |status: &str, n: usize| {
        format!(
            "test result: {status}. {n} passed; 0 failed; 0 ignored; finished in 0.{}s\n",
            n * 7
        )
    };
    let failed = row("FAILED", 9);
    let passed = |from: usize| -> String { (from..from + 5).map(|n| row("ok", n * n)).collect() };
    let input = format!("{}{failed}{}", passed(1), passed(20));
    let output = logs(&input);
    assert_eq!(output.matches("  x5\n").count(), 2, "{output}");
    assert!(output.contains(&format!("\n{failed}test result: ok. {{}}")));
    assert_eq!(restore(&output), input);
}

#[test]
fn endings_survive_crlf_and_a_missing_final_newline() {
    for text in [CARGO, PING, ROWS] {
        for input in [text.to_owned(), text.replace('\n', "\r\n")] {
            for end in [input.len(), input.trim_end().len()] {
                let output = logs(&input[..end]);
                assert!(output.len() < end);
                assert_eq!(restore(&output), input[..end]);
            }
        }
    }
    let counted = "copied object 8 of the set\r\ncopied object 9 of the set\r\ncopied object 10 of the set\r\ncopied object 11 of the set\r\ncopied object 12 of the set";
    let output = logs(counted);
    assert_eq!(
        output,
        "copied object {8..11} of the set  x4\r\ncopied object 12 of the set"
    );
    let valued = "took 5 seconds to finish\r\ntook 9 seconds to finish\r\ntook 2 seconds to finish\r\ntook 7 seconds to finish";
    assert_eq!(
        logs(valued),
        "took {} seconds to finish  x4\r\n5\r\n9\r\n2\r\n7"
    );
}

#[test]
fn ineligible_runs_stay_byte_for_byte() {
    let rows = |count: usize, row: &dyn Fn(usize) -> String| -> String {
        (1..=count).map(|i| row(i * i) + "\n").collect()
    };
    for input in [
        rows(3, &|i| {
            format!("a long enough progress line number {i} of many")
        }),
        rows(6, &|i| {
            format!("a long enough {{\"json\": {i}}} progress line")
        }),
        rows(6, &|i| {
            format!("a long enough closing }} progress line {i}")
        }),
        rows(6, &|i| {
            format!(
                "cols {i} and {} and {} and {} and {}",
                i + 1,
                i + 2,
                i + 3,
                i + 4
            )
        }),
        rows(6, &|i| format!("{i}")),
        rows(6, &|i| format!("{i},{},{}", i * 2, i * 3)),
        rows(6, &|i| {
            format!("src/f.rs:{i}:let value = compute_something();")
        }),
        rows(6, &|i| format!("src/some/long/directory/file_{i}.rs")),
        rows(6, &|i| {
            format!("-rw-r--r--  1 root  wheel  {i} Dec 23 10:00 some_long_name.txt")
        }),
        rows(6, &|i| {
            format!("drwxr-xr-x@ 3 root  wheel  {i} Dec 23 10:00 some_long_name.d")
        }),
        format!(
            "diff --git a/f b/f\n@@ -1,8 +1,8 @@\n{}",
            rows(6, &|i| format!("+    let some_long_name = {i};"))
        ),
        format!(
            "@@ -1,8 +1,8 @@ fn main() {{\n{}",
            rows(6, &|i| format!("     let some_long_name = {i};"))
        ),
        rows(6, &|i| format!("panel_with_a_long_name_{i:03}.test.ts")),
        rows(6, &|i| format!("< let some_long_name = {i};")),
        rows(6, &|i| format!("> let some_long_name = {i};")),
        "a sentence with no digits at all\nand then another one\n".repeat(4),
    ] {
        assert_eq!(logs(&input), input);
    }
}

#[test]
fn input_that_already_uses_the_notation_is_not_folded_again() {
    let once = logs(PING);
    assert_eq!(logs(&once), once);
    for line in ["request {} took {} ms  x4\n", "shard {1..4} uploaded  x4\n"] {
        let input = format!("{line}{PING}");
        assert_eq!(logs(&input), input);
    }
    let lookalikes =
        "reply 1 lost  x5\nreply 4 lost  x5\nreply 9 lost  x5\nreply 2 lost  x5\nplain  x3\n";
    let output = logs(lookalikes);
    assert_eq!(output, "reply {} lost  x5  x4\n1\n4\n9\n2\nplain  x3\n");
    assert_eq!(restore(&output), lookalikes);
}

#[test]
fn long_identical_runs_keep_the_shorter_repeat_count() {
    let waiting = "INFO waiting for worker 14\n".repeat(50);
    let input = format!("{waiting}INFO waiting for worker 15\nINFO waiting for worker 17\n");
    assert_eq!(
        logs(&input),
        "INFO waiting for worker 14 ×50\nINFO waiting for worker 15\nINFO waiting for worker 17\n"
    );
}

#[test]
fn generated_rows_restore_and_never_cost_more_tokens() {
    let mut seed = 7u64;
    let mut next = move |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut folded = 0;
    for _ in 0..400 {
        let mut input = String::new();
        let ending = ["\n", "\r\n"][next(2) as usize];
        for _ in 0..3 {
            let (columns, start) = (next(6) + 1, next(12));
            let kinds: Vec<u64> = (0..columns).map(|_| next(5)).collect();
            let words = ["t", " ms, ", "-", " step ", "=", ".", " "];
            let word = words[next(7) as usize];
            for k in 0..next(9) {
                for kind in &kinds {
                    input.push_str(word);
                    input.push_str(&match kind {
                        0 => "17".to_owned(),
                        1 => (start + k).to_string(),
                        2 => format!("{:03}", start + k),
                        3 => format!("{}.{}", next(20), next(1000)),
                        _ => next(3).to_string(),
                    });
                }
                input.push_str(ending);
            }
            input.push_str(["", "between", "between 5"][next(3) as usize]);
            input.push_str(ending);
        }
        if next(2) == 0 {
            input.truncate(input.trim_end().len());
        }
        let output = logs(&input);
        folded += usize::from(output.contains("  x"));
        assert_eq!(restore(&output), input, "{output}");
        assert!(count_tokens(&output).unwrap() <= count_tokens(&input).unwrap());
    }
    assert!(folded > 100, "{folded}");
}

#[test]
fn text_mode_folds_repeats_but_never_number_rows() {
    let text = |input: &str| {
        let mut out = Vec::new();
        tessbit::filter(Mode::Text, input.as_bytes(), &mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    for input in [
        PING,
        "shard 1 is up\nshard 2 is up\nshard 3 is up\nshard 4 is up\n",
    ] {
        assert!(logs(input).len() < input.len());
        assert_eq!(text(input), input);
    }
    assert_eq!(text("long line\nlong line\n"), "long line ×2\n");
}

#[test]
fn a_pipeline_stage_prints_the_same_bytes() {
    let run = |args: &[&str], input: &str| {
        let home = std::env::temp_dir();
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(["filter", "--mode", "logs"])
            .args(args)
            .current_dir(&home)
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
        drop(stdin);
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    for input in [CARGO, PING, ROWS] {
        assert_eq!(run(&[], input), logs(input));
        assert_eq!(run(&["--pipeline"], input), logs(input));
    }
}
