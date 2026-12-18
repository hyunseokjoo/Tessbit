use serde::Serialize;
use std::{io, process::ExitCode, time::Instant};
use tessbit::{Mode, TOKENIZER, TOKENIZER_VERSION, Unmeasured, count_tokens, filter_with_counter};

const REPETITIONS: usize = 100;

struct Example {
    id: &'static str,
    input: &'static str,
    mode: Mode,
    expected: &'static str,
    required: &'static [(&'static str, &'static str)],
}

const EXAMPLES: &[Example] = &[
    Example {
        id: "repeated_logs",
        input: concat!(
            "retrying connection\nretrying connection\nretrying connection\n",
            "ERROR E_CONN_042: connection refused\n",
        ),
        mode: Mode::Logs,
        expected: "retrying connection ×3\nERROR E_CONN_042: connection refused\n",
        required: &[
            ("connection_error", "E_CONN_042"),
            ("retry", "retrying connection"),
        ],
    },
    Example {
        id: "timestamp_logs",
        input: concat!(
            "2026-01-01T00:00:01Z retrying connection\n",
            "2026-01-01T00:00:02Z retrying connection\n",
            "ERROR E_TIMEOUT_504\n",
        ),
        mode: Mode::Logs,
        expected: concat!(
            "2026-01-01T00:00:01Z retrying connection\n",
            "2026-01-01T00:00:02Z retrying connection\n",
            "ERROR E_TIMEOUT_504\n",
        ),
        required: &[
            ("first_time", "2026-01-01T00:00:01Z"),
            ("second_time", "2026-01-01T00:00:02Z"),
            ("timeout_error", "E_TIMEOUT_504"),
        ],
    },
    Example {
        id: "json",
        input: "{\n  \"message\": \"keep this space\",\n  \"error\": \"E_AUTH_401\",\n  \"value\": 1.00E-2\n}\n",
        mode: Mode::Json,
        expected: "{\"message\":\"keep this space\",\"error\":\"E_AUTH_401\",\"value\":1.00E-2}",
        required: &[
            ("message", "keep this space"),
            ("auth_error", "E_AUTH_401"),
            ("number_literal", "1.00E-2"),
        ],
    },
    Example {
        id: "rust_tests",
        input: concat!(
            "running 2 tests\ntest tests::happy ... ok\ntest tests::broken ... FAILED\n",
            "thread 'tests::broken' panicked at src/lib.rs:8:5:\n",
            "assertion failed: E_ASSERT_007\n",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored\n",
        ),
        mode: Mode::Logs,
        expected: concat!(
            "running 2 tests\ntest tests::happy ... ok\ntest tests::broken ... FAILED\n",
            "thread 'tests::broken' panicked at src/lib.rs:8:5:\n",
            "assertion failed: E_ASSERT_007\n",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored\n",
        ),
        required: &[
            ("passing_test", "test tests::happy ... ok"),
            ("failing_test", "test tests::broken ... FAILED"),
            ("assertion_error", "E_ASSERT_007"),
            ("source_location", "src/lib.rs:8:5"),
            ("summary", "1 passed; 1 failed"),
        ],
    },
    Example {
        id: "code",
        input: "fn main() {\n    let text = \"a  b\";\n    assert_eq!(text.len(), 4);\n}\n",
        mode: Mode::Logs,
        expected: "fn main() {\n    let text = \"a  b\";\n    assert_eq!(text.len(), 4);\n}\n",
        required: &[(
            "code_exact",
            "fn main() {\n    let text = \"a  b\";\n    assert_eq!(text.len(), 4);\n}\n",
        )],
    },
];

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Tokens {
    Measured {
        input_tokens: u64,
        output_tokens: u64,
        saved_tokens: i128,
    },
    Unmeasured {
        reason: String,
    },
}

fn measure_tokens(
    input: &str,
    output: &str,
    mut counter: impl FnMut(&str) -> Result<u64, Unmeasured>,
) -> Tokens {
    match (counter(input), counter(output)) {
        (Ok(input_tokens), Ok(output_tokens)) => Tokens::Measured {
            input_tokens,
            output_tokens,
            saved_tokens: i128::from(input_tokens) - i128::from(output_tokens),
        },
        (before, after) => Tokens::Unmeasured {
            reason: format!("input: {before:?}; output: {after:?}"),
        },
    }
}

#[derive(Serialize)]
struct Timing {
    repetitions: usize,
    unit: &'static str,
    p50: u128,
    p95: u128,
}

#[derive(Serialize)]
struct Evaluation {
    example_id: &'static str,
    mode: &'static str,
    negative_control: bool,
    output: String,
    tokens: Tokens,
    missing_required_ids: Vec<&'static str>,
    matches_expected_output: bool,
    timing: Timing,
}

impl Evaluation {
    fn checks_passed(&self) -> bool {
        self.missing_required_ids.is_empty()
            && self.matches_expected_output
            && matches!(self.tokens, Tokens::Measured { .. })
    }
}

fn missing_required(example: &Example, output: &str) -> Vec<&'static str> {
    example
        .required
        .iter()
        .filter_map(|&(id, text)| (!output.contains(text)).then_some(id))
        .collect()
}

fn evaluate(example: &Example, mode: Mode, negative_control: bool) -> io::Result<Evaluation> {
    let mut output = Vec::with_capacity(example.input.len());
    let mut samples = Vec::with_capacity(REPETITIONS);
    for _ in 0..REPETITIONS {
        output.clear();
        let start = Instant::now();
        // Disable internal token counting; count pass and filtered final text below.
        let result = filter_with_counter(mode, example.input.as_bytes(), &mut output, |_| {
            Err(Unmeasured::StreamingPass)
        });
        let elapsed = start.elapsed();
        result?;
        samples.push(elapsed.as_nanos());
    }
    let mut output = String::from_utf8(output).map_err(io::Error::other)?;
    if negative_control {
        // Deliberately corrupt a real emitted error code, outside the filter timer.
        output = output.replace("E_CONN_042", "[removed]");
    }
    let tokens = measure_tokens(example.input, &output, count_tokens);
    samples.sort_unstable();
    let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
    Ok(Evaluation {
        example_id: example.id,
        mode: mode.name(),
        negative_control,
        missing_required_ids: missing_required(example, &output),
        matches_expected_output: output
            == if mode == Mode::Pass {
                example.input
            } else {
                example.expected
            },
        output,
        tokens,
        timing: Timing {
            repetitions: REPETITIONS,
            unit: "ns",
            p50: percentile(50),
            p95: percentile(95),
        },
    })
}

#[derive(Serialize)]
struct Report {
    schema_version: u8,
    tokenizer: &'static str,
    tokenizer_version: &'static str,
    results: Vec<Evaluation>,
}

fn run(negative_control: bool) -> tessbit::Result<bool> {
    let mut results = Vec::new();
    for example in EXAMPLES
        .iter()
        .take(if negative_control { 1 } else { EXAMPLES.len() })
    {
        for mode in [Mode::Pass, example.mode] {
            results.push(evaluate(
                example,
                mode,
                negative_control && mode != Mode::Pass,
            )?);
        }
    }
    let passed = results.iter().all(Evaluation::checks_passed);
    let report = Report {
        schema_version: 1,
        tokenizer: TOKENIZER,
        tokenizer_version: TOKENIZER_VERSION,
        results,
    };
    serde_json::to_writer_pretty(io::stdout().lock(), &report)?;
    Ok(passed)
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let negative_control = match args.as_slice() {
        [] => false,
        [arg] if arg == "--negative-control" => true,
        _ => {
            eprintln!("usage: filter_eval [--negative-control]");
            return ExitCode::from(2);
        }
    };
    match run(negative_control) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("filter_eval: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increased_tokens_are_negative_savings() {
        let result = measure_tokens("before", "after", |text| {
            Ok(if text == "before" { 60 } else { 65 })
        });
        assert!(matches!(
            result,
            Tokens::Measured {
                saved_tokens: -5,
                ..
            }
        ));
    }

    #[test]
    fn either_counting_failure_is_unmeasured_and_both_texts_are_counted() {
        for failed_text in ["before", "after"] {
            let mut calls = Vec::new();
            let result = measure_tokens("before", "after", |text| {
                calls.push(text.to_owned());
                if text == failed_text {
                    Err(Unmeasured::TokenizerUnavailable("injected".into()))
                } else {
                    Ok(42)
                }
            });
            assert_eq!(calls, ["before", "after"]);
            let json = serde_json::to_value(result).unwrap();
            assert_eq!(json["status"], "unmeasured");
            assert!(json["reason"].as_str().unwrap().contains("injected"));
            assert!(json.get("saved_tokens").is_none());
        }
    }

    #[test]
    fn repeated_logs_shrink_but_timestamp_differences_stay_exact() {
        for example in &EXAMPLES[..2] {
            let pass = evaluate(example, Mode::Pass, false).unwrap();
            let logs = evaluate(example, Mode::Logs, false).unwrap();
            assert!(pass.checks_passed());
            assert!(logs.checks_passed());
            assert_eq!(pass.output, example.input);
            assert_eq!(logs.output, example.expected);
            if example.id == "repeated_logs" {
                assert!(logs.output.len() < example.input.len());
                assert!(
                    matches!(logs.tokens, Tokens::Measured { saved_tokens, .. } if saved_tokens > 0)
                );
            } else {
                assert_eq!(logs.output, example.input);
                assert!(matches!(
                    logs.tokens,
                    Tokens::Measured {
                        saved_tokens: 0,
                        ..
                    }
                ));
            }
        }
    }

    #[test]
    fn all_required_strings_exist_in_the_input_and_control_removes_a_real_code() {
        for example in EXAMPLES {
            assert!(missing_required(example, example.input).is_empty());
        }
        let control = evaluate(&EXAMPLES[0], Mode::Logs, true).unwrap();
        assert!(EXAMPLES[0].input.contains("E_CONN_042"));
        assert!(!control.output.contains("E_CONN_042"));
        assert_eq!(control.missing_required_ids, ["connection_error"]);
        assert!(!control.checks_passed());
    }

    #[test]
    fn token_counts_use_the_actual_final_output_including_pass_and_control() {
        for (mode, control) in [(Mode::Pass, false), (Mode::Logs, false), (Mode::Logs, true)] {
            let result = evaluate(&EXAMPLES[0], mode, control).unwrap();
            let Tokens::Measured {
                input_tokens,
                output_tokens,
                saved_tokens,
            } = result.tokens
            else {
                panic!("fixed short input must be measured");
            };
            assert_eq!(input_tokens, count_tokens(EXAMPLES[0].input).unwrap());
            assert_eq!(output_tokens, count_tokens(&result.output).unwrap());
            assert_eq!(
                saved_tokens,
                i128::from(input_tokens) - i128::from(output_tokens)
            );
        }
    }
}
