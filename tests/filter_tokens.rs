use std::{
    cell::Cell,
    io::{self, Read, Write},
};
use tessbit::{
    ByteCounts, Mode, Optimization, Unmeasured, count_tokens, filter, filter_with_counter,
};

#[test]
fn spaces_before_symbols_and_marks_must_not_bypass_the_limit() {
    for text in [
        format!("  !\u{301}{}", "!".repeat(65533)),
        format!("\"  {}\"", "!\u{301}".repeat(21846)),
    ] {
        for mode in [Mode::Logs, Mode::Json] {
            let mut output = vec![];
            let mut calls = 0;
            let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |_| {
                calls += 1;
                Ok(60)
            })
            .unwrap();
            assert_eq!(output, text.as_bytes());
            assert_eq!(calls, 0);
            assert_eq!(filtered.tokens, Err(Unmeasured::TokenSpanTooLong));
        }
    }
}

#[test]
fn spaces_before_symbol_then_boundary_word_are_measured() {
    let text = format!("  !{}", "a".repeat(65536));
    for mode in [Mode::Logs, Mode::Json] {
        let mut output = vec![];
        let mut calls = 0;
        let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |_| {
            calls += 1;
            Ok(8194)
        })
        .unwrap();
        assert_eq!(output, text.as_bytes());
        assert_eq!(calls, 2);
        assert_eq!(
            filtered.tokens.unwrap(),
            Optimization {
                input_tokens: 8194,
                output_tokens: 8194
            }
        );
    }
    let mut output = vec![];
    assert_eq!(
        filter(Mode::Logs, text.as_bytes(), &mut output)
            .unwrap()
            .tokens,
        Ok(Optimization {
            input_tokens: 8194,
            output_tokens: 8194
        })
    );
    assert_eq!(output, text.as_bytes());
}

#[test]
fn long_single_line_json_is_measured_exactly() {
    let compact = format!(
        "[{}]",
        vec![r#"{"name":"value","id":12345}"#; 4096].join(",")
    );
    let input = compact.replace(',', ", ");
    assert!(input.len() > 64 * 1024 && compact.len() > 64 * 1024);
    let mut output = vec![];
    let filtered = filter(Mode::Json, input.as_bytes(), &mut output).unwrap();
    assert_eq!(output, compact.as_bytes());
    assert_eq!(
        filtered.tokens,
        Ok(Optimization {
            input_tokens: count_tokens(&input).unwrap(),
            output_tokens: count_tokens(&compact).unwrap(),
        })
    );
}

#[test]
fn token_span_limit_is_inclusive_for_words_and_whitespace() {
    let limit = 64 * 1024;
    for mode in [Mode::Logs, Mode::Json] {
        for length in [limit - 1, limit, limit + 1] {
            for c in ['a', '\n'] {
                let text = c.to_string().repeat(length);
                let expected = if c == '\n' && mode == Mode::Logs {
                    format!(" ×{length}\n")
                } else {
                    text.clone()
                };
                let mut output = vec![];
                let mut calls = 0;
                let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |_| {
                    calls += 1;
                    Ok(60)
                })
                .unwrap();
                assert_eq!(output, expected.as_bytes());
                assert_eq!(
                    filtered.bytes,
                    ByteCounts {
                        input_bytes: text.len() as u64,
                        output_bytes: expected.len() as u64,
                    }
                );
                if length <= limit {
                    assert_eq!(calls, 2);
                    assert_eq!(filtered.tokens.unwrap().saved_tokens(), 0);
                } else {
                    assert_eq!(calls, 0);
                    assert_eq!(filtered.tokens, Err(Unmeasured::TokenSpanTooLong));
                }
            }
        }
    }
}

#[test]
fn output_span_is_checked_before_either_counter_call() {
    let limit = 64 * 1024;
    let mode = Mode::Json;
    let text = format!("[ {} ]", vec!["\"\""; limit / 2].join(", "));
    let expected = format!("[{}]", vec!["\"\""; limit / 2].join(","));
    let mut output = vec![];
    let flushed = Cell::new(false);
    let filtered = filter_with_counter(
        mode,
        text.as_bytes(),
        ObservedOutput {
            bytes: &mut output,
            flushed: &flushed,
        },
        |_| panic!("oversize output must prevent BOTH counter calls"),
    )
    .unwrap();
    assert!(flushed.get());
    assert_eq!(output, expected.as_bytes());
    assert_eq!(
        filtered.bytes,
        ByteCounts {
            input_bytes: text.len() as u64,
            output_bytes: expected.len() as u64,
        }
    );
    assert_eq!(filtered.tokens, Err(Unmeasured::TokenSpanTooLong));
}

#[test]
fn symbol_tail_and_combining_marks_cannot_bypass_the_limit() {
    for text in [
        format!("{}\n{}", "!".repeat(65536), "/".repeat(65535)),
        format!("!!{}", "\u{301}".repeat(32768)),
    ] {
        for mode in [Mode::Logs, Mode::Json] {
            let mut output = vec![];
            let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |_| {
                panic!("oversize o200k piece must prevent both calls")
            })
            .unwrap();
            assert_eq!(output, text.as_bytes());
            assert_eq!(filtered.tokens, Err(Unmeasured::TokenSpanTooLong));
        }
    }
}

#[test]
fn dangerous_piece_boundaries_use_bytes_and_include_symbol_tails() {
    let limit = 65536;
    for (unit, padding) in [
        ("한", "a"),
        ("\u{301}", "a"),
        ("🦀", "!"),
        ("\u{2003}", " "),
    ] {
        let boundary = format!(
            "{}{}",
            unit.repeat(limit / unit.len()),
            padding.repeat(limit % unit.len())
        );
        for (text, allowed) in [
            (boundary.clone(), true),
            (format!("{boundary}{unit}"), false),
        ] {
            for mode in [Mode::Logs, Mode::Json] {
                let mut calls = 0;
                let mut output = vec![];
                let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |_| {
                    calls += 1;
                    Ok(60)
                })
                .unwrap();
                assert_eq!(output, text.as_bytes());
                assert_eq!(calls, if allowed { 2 } else { 0 });
                assert_eq!(filtered.tokens.is_ok(), allowed);
            }
        }
    }
    for (tail, allowed) in [("\r\n", true), ("\r\n/", false)] {
        let text = format!("{}{tail}", "!".repeat(limit - 2));
        let mut calls = 0;
        let mut output = vec![];
        let filtered = filter_with_counter(Mode::Logs, text.as_bytes(), &mut output, |_| {
            calls += 1;
            Ok(60)
        })
        .unwrap();
        assert_eq!(output, text.as_bytes());
        assert_eq!(calls, if allowed { 2 } else { 0 });
        assert_eq!(filtered.tokens.is_ok(), allowed);
    }
}

#[test]
fn separated_words_and_long_numbers_are_measured() {
    for text in [
        "hello world ".repeat(8192),
        "1234567890".repeat(10000),
        "Ab".repeat(65536),
    ] {
        for mode in [Mode::Logs, Mode::Json] {
            let mut calls = 0;
            let mut output = vec![];
            let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |whole| {
                assert_eq!(whole, text);
                calls += 1;
                Ok(60)
            })
            .unwrap();
            assert_eq!(calls, 2);
            assert_eq!(output, text.as_bytes());
            assert_eq!(filtered.tokens.unwrap().saved_tokens(), 0);
        }
    }
}

#[test]
fn eight_mib_words_and_symbols_skip_counting_and_preserve_output() {
    for value in *b"a-" {
        let input = vec![value; 8 * 1024 * 1024];
        for mode in [Mode::Logs, Mode::Json] {
            let mut output = vec![];
            let filtered = filter_with_counter(mode, &input[..], &mut output, |_| {
                panic!("8 MiB line must not load or call the tokenizer")
            })
            .unwrap();
            assert_eq!(output, input);
            assert_eq!(
                filtered.bytes,
                ByteCounts {
                    input_bytes: input.len() as u64,
                    output_bytes: input.len() as u64,
                }
            );
            assert_eq!(filtered.tokens, Err(Unmeasured::TokenSpanTooLong));
        }
    }
}

#[test]
fn eight_mib_space_symbol_mark_case_never_calls_the_counter() {
    let input = format!("  {}", "!\u{301}".repeat(2_796_202));
    assert_eq!(input.len(), 8 * 1024 * 1024);
    for mode in [Mode::Logs, Mode::Json] {
        let mut output = vec![];
        let filtered = filter_with_counter(mode, input.as_bytes(), &mut output, |_| {
            panic!("review's 8 MiB piece must not reach the counter")
        })
        .unwrap();
        assert_eq!(output, input.as_bytes());
        assert_eq!(filtered.tokens, Err(Unmeasured::TokenSpanTooLong));
    }
}

#[test]
fn unicode_whitespace_and_slashes_cannot_bypass_the_run_limit() {
    let limit = 64 * 1024;
    for (text, logs) in [
        (
            "\u{2003}\n".repeat(limit / 4 + 1),
            format!("\u{2003} ×{}\n", limit / 4 + 1),
        ),
        (
            "/\n".repeat(limit / 2 + 1),
            format!("/ ×{}\n", limit / 2 + 1),
        ),
    ] {
        for mode in [Mode::Logs, Mode::Json] {
            let mut output = vec![];
            let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |_| {
                panic!("oversize cross-line run must not invoke the tokenizer")
            })
            .unwrap();
            assert_eq!(
                output,
                if mode == Mode::Logs {
                    logs.as_bytes()
                } else {
                    text.as_bytes()
                }
            );
            assert_eq!(filtered.tokens, Err(Unmeasured::TokenSpanTooLong));
        }
    }
}

#[test]
fn many_short_lines_still_count_the_whole_input_and_output() {
    let text = "a\nb\n".repeat(32 * 1024);
    for mode in [Mode::Logs, Mode::Json] {
        let mut output = vec![];
        let mut calls = 0;
        let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |whole| {
            assert_eq!(whole, text);
            calls += 1;
            Ok(if calls == 1 { 60 } else { 65 })
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(output, text.as_bytes());
        assert_eq!(filtered.tokens.unwrap().saved_tokens(), -5);
    }
}

#[test]
fn counts_only_the_whole_input_and_final_output() {
    let input = "first long line\nfirst long line\nsecond long line\nsecond long line\n";
    let expected = "first long line ×2\nsecond long line ×2\n";
    for (before, after, saved) in [(100, 60, 40), (60, 60, 0), (60, 65, -5)] {
        let mut calls = vec![];
        let mut output = vec![];
        let filtered = filter_with_counter(Mode::Logs, input.as_bytes(), &mut output, |text| {
            calls.push(text.to_owned());
            Ok(if calls.len() == 1 { before } else { after })
        })
        .unwrap();
        assert_eq!(calls, [input, expected]);
        assert_eq!(output, expected.as_bytes());
        assert_eq!(
            filtered.bytes,
            ByteCounts {
                input_bytes: input.len() as u64,
                output_bytes: expected.len() as u64
            }
        );
        let tokens = filtered.tokens.unwrap();
        assert_eq!(
            tokens,
            Optimization {
                input_tokens: before,
                output_tokens: after
            }
        );
        assert_eq!(tokens.saved_tokens(), saved);
    }
}

#[test]
fn default_counter_measures_the_emitted_bytes() {
    for (mode, input, expected) in [
        (Mode::Logs, "한글\r\n한글\r\n", "한글 ×2\r\n"),
        (Mode::Json, "{ \"x\": [ 1, 2 ] }", "{\"x\":[1,2]}"),
    ] {
        let mut output = vec![];
        let filtered = filter(mode, input.as_bytes(), &mut output).unwrap();
        assert_eq!(output, expected.as_bytes());
        assert_eq!(
            filtered.tokens,
            Ok(Optimization {
                input_tokens: count_tokens(input).unwrap(),
                output_tokens: count_tokens(expected).unwrap(),
            })
        );
    }
}

#[test]
fn unchanged_utf8_is_still_measured_twice() {
    for mode in [Mode::Logs, Mode::Json] {
        for text in ["", "[ 1,", "x\nx\n", "한글\r\n끝"] {
            let mut output = vec![];
            let mut calls = vec![];
            let filtered = filter_with_counter(mode, text.as_bytes(), &mut output, |whole| {
                calls.push(whole.to_owned());
                Ok(60)
            })
            .unwrap();
            assert_eq!(output, text.as_bytes());
            assert_eq!(calls, [text, text]);
            assert_eq!(filtered.tokens.unwrap().saved_tokens(), 0);
        }
    }
}

#[test]
fn invalid_utf8_is_unmeasured_and_byte_exact() {
    for mode in [Mode::Logs, Mode::Json] {
        let input = b"repeated\nrepeated\n\xff";
        let mut output = vec![];
        let filtered = filter_with_counter(mode, &input[..], &mut output, |_| {
            panic!("invalid UTF-8 must not reach the tokenizer")
        })
        .unwrap();
        assert_eq!(output, input);
        assert_eq!(filtered.tokens, Err(Unmeasured::InvalidUtf8));
        assert_eq!(
            filtered.bytes,
            ByteCounts {
                input_bytes: input.len() as u64,
                output_bytes: input.len() as u64
            }
        );
    }
}

struct ObservedOutput<'a> {
    bytes: &'a mut Vec<u8>,
    flushed: &'a Cell<bool>,
}

impl Write for ObservedOutput<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.bytes.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushed.set(true);
        Ok(())
    }
}

#[test]
fn counting_runs_after_writes_and_flush_even_when_counting_fails() {
    for (mode, input, expected) in [
        (Mode::Logs, "long line\nlong line\n", "long line ×2\n"),
        (Mode::Json, "[ 1, 2 ]", "[1,2]"),
    ] {
        for fail_on in [0, 1, 2] {
            let flushed = Cell::new(false);
            let mut output = vec![];
            let mut calls = 0;
            let reason = Unmeasured::TokenizerUnavailable("injected failure".into());
            let filtered = filter_with_counter(
                mode,
                input.as_bytes(),
                ObservedOutput {
                    bytes: &mut output,
                    flushed: &flushed,
                },
                |_| {
                    assert!(flushed.get());
                    calls += 1;
                    if calls == fail_on {
                        Err(reason.clone())
                    } else {
                        Ok(42)
                    }
                },
            )
            .unwrap();
            assert_eq!(output, expected.as_bytes());
            assert_eq!(
                filtered.bytes,
                ByteCounts {
                    input_bytes: input.len() as u64,
                    output_bytes: expected.len() as u64
                }
            );
            if fail_on == 0 {
                assert_eq!(calls, 2);
                assert_eq!(filtered.tokens.unwrap().saved_tokens(), 0);
            } else {
                assert_eq!(calls, fail_on);
                assert_eq!(filtered.tokens, Err(reason));
            }
        }
    }
}

#[test]
fn pass_writes_each_read_before_reading_again() {
    struct Source<'a> {
        read: usize,
        written: &'a Cell<usize>,
    }
    impl Read for Source<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert_eq!(
                self.read,
                self.written.get(),
                "pass buffered input before writing"
            );
            if self.read == 32 {
                return Ok(0);
            }
            buf[0] = 0xff;
            self.read += 1;
            Ok(1)
        }
    }
    struct Sink<'a>(&'a Cell<usize>);
    impl Write for Sink<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            assert_eq!(buf, &[0xff]);
            self.0.set(self.0.get() + buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let written = Cell::new(0);
    let filtered = filter_with_counter(
        Mode::Pass,
        Source {
            read: 0,
            written: &written,
        },
        Sink(&written),
        |_| panic!("pass must not invoke the tokenizer"),
    )
    .unwrap();
    assert_eq!(written.get(), 32);
    assert_eq!(filtered.tokens, Err(Unmeasured::StreamingPass));
    assert_eq!(
        filtered.bytes,
        ByteCounts {
            input_bytes: 32,
            output_bytes: 32
        }
    );
}

#[test]
fn io_errors_are_returned_before_token_counting() {
    struct BrokenOutput {
        flush: bool,
    }
    impl Write for BrokenOutput {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.flush {
                Ok(buf.len())
            } else {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }
    struct BrokenInput;
    impl Read for BrokenInput {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
    for mode in [Mode::Pass, Mode::Logs, Mode::Json] {
        let long = vec![b'a'; 64 * 1024 + 1];
        for input in [&b"long line\nlong line\n"[..], &long[..]] {
            for flush in [false, true] {
                let error = filter_with_counter(mode, input, BrokenOutput { flush }, |_| {
                    panic!("failed I/O must not invoke the tokenizer")
                })
                .unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
            }
        }
        let error = filter_with_counter(mode, BrokenInput, io::sink(), |_| {
            panic!("failed reads must not invoke the tokenizer")
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
