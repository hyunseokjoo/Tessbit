use std::{
    cell::Cell,
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use tessbit::{
    Bit, ByteCounts, FilterEngine, JsonBit, LogBit, Mode, Optimization, OutputGuard, Unmeasured,
    Workspace, count_tokens,
};

const LARGE: usize = 8 * 1024 * 1024 + 1;

struct Newline;
impl Bit for Newline {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        output.write_all(input)?;
        output.write_all(b"\n")
    }
    fn filter_large(&self, input: &mut dyn Read, output: &mut dyn Write) -> io::Result<()> {
        io::copy(input, output)?;
        output.write_all(b"\n")
    }
}

struct OneByte;
impl Bit for OneByte {
    fn filter(&self, _: &[u8], output: &mut dyn Write) -> io::Result<()> {
        output.write_all(b"x")
    }
    fn filter_large(&self, input: &mut dyn Read, output: &mut dyn Write) -> io::Result<()> {
        io::copy(input, &mut io::sink())?;
        output.write_all(b"x")
    }
}

#[test]
fn empty_list_streams_each_read_and_never_counts() {
    struct Source<'a>(&'a Cell<usize>, usize);
    impl Read for Source<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert_eq!(self.0.get(), self.1);
            if self.1 == 32 {
                return Ok(0);
            }
            buf[0] = 0xff;
            self.1 += 1;
            Ok(1)
        }
    }
    struct Sink<'a>(&'a Cell<usize>);
    impl Write for Sink<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            assert_eq!(bytes, &[0xff]);
            self.0.set(self.0.get() + bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            assert_eq!(self.0.get(), 32);
            Ok(())
        }
    }
    let written = Cell::new(0);
    let result = FilterEngine::new(&[])
        .filter_with_counter(Source(&written, 0), Sink(&written), |_| {
            panic!("streaming pass cannot count")
        })
        .unwrap();
    assert_eq!(result.tokens, Err(Unmeasured::StreamingPass));
    assert_eq!(result.bytes.input_bytes, 32);
    assert_eq!(result.bytes.output_bytes, 32);
}

#[test]
fn builtins_and_custom_bits_share_ordered_registration() {
    struct ToJson;
    impl Bit for ToJson {
        fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
            assert_eq!(input, "repeated message ×2\n".as_bytes());
            output.write_all(b"[ 1, 2 ]")
        }
    }
    let bits: &[&dyn Bit] = &[&LogBit, &ToJson, &JsonBit];
    let mut output = vec![];
    let mut calls = vec![];
    let result = FilterEngine::new(bits)
        .filter_with_counter(
            &b"repeated message\nrepeated message\n"[..],
            &mut output,
            |text| {
                calls.push(text.to_owned());
                Ok(text.len() as u64)
            },
        )
        .unwrap();
    assert_eq!(output, b"[1,2]");
    assert_eq!(calls, ["repeated message\nrepeated message\n", "[1,2]"]);
    assert_eq!(result.tokens.unwrap().saved_tokens(), 29);
}

#[test]
fn intermediate_growth_is_not_guarded_or_counted_at_any_input_size() {
    struct VerifyThenShrink;
    impl Bit for VerifyThenShrink {
        fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
            assert!(input.ends_with(b"\n"));
            output.write_all(b"x")
        }
        fn filter_large(&self, input: &mut dyn Read, output: &mut dyn Write) -> io::Result<()> {
            let mut last = 0;
            let mut buf = [0; 65536];
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                last = buf[n - 1];
            }
            assert_eq!(last, b'\n');
            output.write_all(b"x")
        }
    }
    for guard in [OutputGuard::Tokens, OutputGuard::Bytes] {
        for size in [8, LARGE] {
            let input = vec![b'a'; size];
            let mut output = vec![];
            let mut calls = vec![];
            let result = FilterEngine::new(&[&Newline, &VerifyThenShrink])
                .with_guard(guard)
                .filter_with_counter(&input[..], &mut output, |text| {
                    calls.push(text.len());
                    Ok(text.len() as u64)
                })
                .unwrap();
            assert_eq!(output, b"x");
            assert_eq!(
                result.bytes,
                ByteCounts {
                    input_bytes: size as u64,
                    output_bytes: 1
                }
            );
            if size == 8 {
                assert_eq!(calls, [8, 1]);
                assert_eq!(result.tokens.unwrap().saved_tokens(), 7);
            } else {
                assert!(calls.is_empty());
                assert_eq!(result.tokens, Err(Unmeasured::InputTooLarge));
            }
        }
    }
}

#[test]
fn single_bit_growth_preserves_the_complete_large_original_under_both_guards() {
    for guard in [OutputGuard::Tokens, OutputGuard::Bytes] {
        for size in [8, LARGE] {
            let mut input = vec![b'a'; size];
            input[size - 1] = b'z';
            let mut output = vec![];
            let result = FilterEngine::new(&[&Newline])
                .with_guard(guard)
                .filter_with_counter(&input[..], &mut output, |s| Ok(s.len() as u64))
                .unwrap();
            assert_eq!(output, input);
            assert_eq!(
                result.bytes,
                ByteCounts {
                    input_bytes: size as u64,
                    output_bytes: size as u64
                }
            );
            if size == LARGE {
                assert_eq!(result.tokens, Err(Unmeasured::InputTooLarge));
            } else {
                assert_eq!(result.tokens.unwrap().saved_tokens(), 0);
            }
        }
    }
}

#[test]
fn default_o200k_guard_rejects_two_to_four_tokens_and_records_zero_savings() {
    let input = b"-----\n-----\n";
    assert_eq!(count_tokens(std::str::from_utf8(input).unwrap()), Ok(2));
    assert_eq!(count_tokens("----- ×2\n"), Ok(4));
    for direct in [false, true] {
        let mut output = vec![];
        let result = if direct {
            FilterEngine::new(&[&LogBit]).filter(&input[..], &mut output)
        } else {
            tessbit::filter(Mode::Logs, &input[..], &mut output)
        }
        .unwrap();
        assert_eq!(output, input);
        assert_eq!(
            result.tokens.unwrap(),
            Optimization {
                input_tokens: 2,
                output_tokens: 2
            }
        );
    }
    let mut output = vec![];
    let result = FilterEngine::new(&[&LogBit])
        .with_guard(OutputGuard::Bytes)
        .filter(&input[..], &mut output)
        .unwrap();
    assert_eq!(output, "----- ×2\n".as_bytes());
    assert_eq!(result.tokens.unwrap().saved_tokens(), -2);
}

#[test]
fn token_ties_keep_the_final_candidate() {
    let mut output = vec![];
    let result = FilterEngine::new(&[&OneByte])
        .filter_with_counter(&b"abcdefgh"[..], &mut output, |_| Ok(4))
        .unwrap();
    assert_eq!(output, b"x");
    assert_eq!(result.tokens.unwrap().saved_tokens(), 0);
}

#[test]
fn counter_failures_preserve_byte_guard_and_the_exact_reason() {
    for guard in [OutputGuard::Tokens, OutputGuard::Bytes] {
        for fail_on in [1, 2] {
            for bit in [&Newline as &dyn Bit, &OneByte] {
                let mut calls = 0;
                let mut output = vec![];
                let reason = Unmeasured::TokenizerUnavailable("injected".into());
                let result = FilterEngine::new(&[bit])
                    .with_guard(guard)
                    .filter_with_counter(&b"abcdefgh"[..], &mut output, |_| {
                        calls += 1;
                        if calls == fail_on {
                            Err(reason.clone())
                        } else {
                            Ok(4)
                        }
                    })
                    .unwrap();
                assert_eq!(result.tokens, Err(reason));
                assert!(result.bytes.output_bytes <= result.bytes.input_bytes);
                assert_eq!(result.bytes.output_bytes, output.len() as u64);
                assert_eq!(
                    output,
                    if result.bytes.output_bytes == 8 {
                        &b"abcdefgh"[..]
                    } else {
                        &b"x"[..]
                    }
                );
            }
        }
    }
}

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "tessbit-engine-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn write_and_final_flush_errors_at_both_sizes_never_produce_success_records() {
    struct Broken(bool);
    impl Write for Broken {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0 {
                Ok(bytes.len())
            } else {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }
    let home = Home::new();
    let ws = Workspace::new(&home.0, &home.0).unwrap();
    futures_executor::block_on(ws.init()).unwrap();
    for guard in [OutputGuard::Tokens, OutputGuard::Bytes] {
        for size in [8, LARGE] {
            for flush in [false, true] {
                let result = FilterEngine::new(&[&OneByte])
                    .with_guard(guard)
                    .filter_with_counter(io::repeat(b'a').take(size as u64), Broken(flush), |_| {
                        Ok(1)
                    });
                if let Ok(filtered) = &result {
                    futures_executor::block_on(ws.record(Mode::Logs, filtered.clone())).unwrap();
                }
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
            }
        }
    }
    assert_eq!(
        futures_executor::block_on(ws.stats(false))
            .unwrap()
            .total
            .calls,
        0
    );
}

#[cfg(unix)]
#[test]
fn real_cli_failed_output_does_not_record_small_or_large_calls() {
    use std::{
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::{Command, Stdio},
    };
    let home = Home::new();
    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .env("HOME", &home.0)
            .current_dir(&home.0)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result
    };
    run(&["init"]);
    for size in [8, LARGE] {
        let (output, closed) = UnixStream::pair().unwrap();
        drop(closed);
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(["filter", "--mode", "logs"])
            .env("HOME", &home.0)
            .current_dir(&home.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(OwnedFd::from(output)))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&vec![b'a'; size])
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(!result.status.success());
    }
    let result = run(&["stats", "--json"]);
    let stats: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(stats["total"]["calls"], 0);
}

#[cfg(unix)]
#[test]
fn candidate_storage_failure_replays_the_original_without_sigxfsz() {
    use std::{os::unix::process::CommandExt, process::Command};
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "bit_engine::candidate_storage_limit_child",
            "--nocapture",
        ])
        .env("TESSBIT_ENGINE_LIMIT_CHILD", "1");
    unsafe {
        command.pre_exec(|| {
            if libc::signal(libc::SIGXFSZ, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            let mut signals = std::mem::zeroed();
            libc::sigemptyset(&mut signals);
            libc::sigaddset(&mut signals, libc::SIGXFSZ);
            let error = libc::pthread_sigmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut());
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            let limit = libc::rlimit {
                rlim_cur: LARGE as _,
                rlim_max: LARGE as _,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{:?}: {}{}",
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(unix)]
#[test]
fn candidate_storage_limit_child() {
    if std::env::var_os("TESSBIT_ENGINE_LIMIT_CHILD").is_none() {
        return;
    }
    for guard in [OutputGuard::Tokens, OutputGuard::Bytes] {
        let mut output = vec![];
        let result = FilterEngine::new(&[&Newline])
            .with_guard(guard)
            .filter(io::repeat(b'a').take(LARGE as u64), &mut output)
            .unwrap();
        assert_eq!(output.len(), LARGE);
        assert!(output.iter().all(|&byte| byte == b'a'));
        assert_eq!(
            result.bytes,
            ByteCounts {
                input_bytes: LARGE as u64,
                output_bytes: LARGE as u64
            }
        );
        assert_eq!(result.tokens, Err(Unmeasured::InputTooLarge));
    }
}

#[test]
fn custom_bit_errors_are_not_mistaken_for_storage_fallback() {
    struct Failing;
    impl Bit for Failing {
        fn filter(&self, _: &[u8], _: &mut dyn Write) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
        fn filter_large(&self, _: &mut dyn Read, _: &mut dyn Write) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
    for guard in [OutputGuard::Tokens, OutputGuard::Bytes] {
        for size in [8, LARGE] {
            let mut output = vec![];
            let error = FilterEngine::new(&[&Failing])
                .with_guard(guard)
                .filter(io::repeat(b'a').take(size as u64), &mut output)
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(output.is_empty());
        }
    }
}

#[test]
fn real_cli_token_rejection_records_original_bytes_and_zero_savings() {
    use std::process::{Command, Stdio};
    let home = Home::new();
    let command = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
        command.args(args).env("HOME", &home.0).current_dir(&home.0);
        command
    };
    let initialized = command(&["init"]).output().unwrap();
    assert!(initialized.status.success());
    let mut child = command(&["filter", "--mode", "logs"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = b"-----\n-----\n";
    child.stdin.take().unwrap().write_all(input).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, input);
    let result = command(&["stats", "--json"]).output().unwrap();
    assert!(result.status.success());
    let stats: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let total = &stats["total"];
    assert_eq!(total["calls"], 1);
    assert_eq!(total["input_bytes"], input.len());
    assert_eq!(total["output_bytes"], input.len());
    assert_eq!(total["tokens"]["input_tokens"], 2);
    assert_eq!(total["tokens"]["output_tokens"], 2);
    assert_eq!(total["tokens"]["saved_tokens"], 0);
}
