use std::io::{self, Read};
use tessbit::{ByteCounts, Mode, Unmeasured, filter_with_counter};

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Tracked;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
fn allocated(n: usize) {
    let live = LIVE.fetch_add(n, Ordering::Relaxed) + n;
    PEAK.fetch_max(live, Ordering::Relaxed);
}
unsafe impl GlobalAlloc for Tracked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            allocated(layout.size());
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe {
            System.dealloc(ptr, layout);
        }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, n: usize) -> *mut u8 {
        let new = unsafe { System.realloc(ptr, layout, n) };
        if !new.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            allocated(n);
        }
        new
    }
}
#[global_allocator]
static ALLOCATOR: Tracked = Tracked;

const LIMIT: usize = 8 * 1024 * 1024;

fn logs(input: impl Read) -> (Vec<u8>, tessbit::Filtered) {
    let mut output = Vec::new();
    let result = filter_with_counter(Mode::Logs, input, &mut output, |_| Ok(1)).unwrap();
    (output, result)
}

#[test]
fn eight_mib_boundaries_and_cross_boundary_runs() {
    for size in [LIMIT - 1, LIMIT, LIMIT + 1] {
        let prefix = b"ERROR unique first\n";
        let repeated = b"ERROR timeout\n";
        let count = (size - prefix.len()) / repeated.len();
        let padding = size - prefix.len() - count * repeated.len();
        let mut input = prefix.to_vec();
        input.extend_from_slice(&vec![b' '; padding]);
        if padding > 0 {
            *input.last_mut().unwrap() = b'\n';
        }
        input.extend(repeated.repeat(count));
        assert_eq!(input.len(), size);
        let mut expected = input[..prefix.len() + padding].to_vec();
        expected.extend(format!("ERROR timeout ×{count}\n").as_bytes());
        let (output, result) = logs(&input[..]);
        assert_eq!(output, expected);
        assert_eq!(
            result.bytes,
            ByteCounts {
                input_bytes: size as u64,
                output_bytes: expected.len() as u64
            }
        );
        assert_eq!(
            result.tokens,
            if size > LIMIT {
                Err(Unmeasured::InputTooLarge)
            } else {
                Ok(tessbit::Optimization {
                    input_tokens: 1,
                    output_tokens: 1,
                })
            }
        );
    }
}

#[test]
fn six_hundred_thousand_lines_become_twenty_three_bytes() {
    let input = b"ERROR timeout\n".repeat(600_000);
    assert_eq!(input.len(), 8_400_000);
    let (output, result) = logs(&input[..]);
    assert_eq!(output, "ERROR timeout ×600000\n".as_bytes());
    assert_eq!(
        result.bytes,
        ByteCounts {
            input_bytes: 8_400_000,
            output_bytes: 23
        }
    );
    assert_eq!(result.tokens, Err(Unmeasured::InputTooLarge));
}

#[test]
fn large_logs_preserve_unique_errors_crlf_and_final_ending() {
    for final_ending in ["", "\r\n"] {
        let input = format!(
            "{}ERROR unique A\r\n{}ERROR unique B\r\nlast message\r\nlast message{final_ending}",
            "ERROR timeout\r\n".repeat(600_000),
            "retry message\r\n".repeat(3)
        );
        let expected = format!(
            "ERROR timeout ×600000\r\nERROR unique A\r\nretry message ×3\r\nERROR unique B\r\nlast message ×2{final_ending}"
        );
        let (output, result) = logs(input.as_bytes());
        assert_eq!(output, expected.as_bytes());
        assert_eq!(result.bytes.output_bytes, expected.len() as u64);
    }
}

struct Chunks<R>(R, usize);
impl<R: Read> Read for Chunks<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.1);
        self.0.read(&mut buf[..n])
    }
}

#[test]
fn late_invalid_and_split_utf8_preserve_every_byte() {
    for tail in [&b"\xff"[..], &b"\xf0\x9f"[..], &b"\xe2(\xa1"[..]] {
        let mut input = b"ERROR timeout\n".repeat(600_000);
        input.extend_from_slice(tail);
        let (output, result) = logs(Chunks(&input[..], 997));
        assert_eq!(output, input);
        assert_eq!(result.bytes.input_bytes, result.bytes.output_bytes);
        assert_eq!(result.tokens, Err(Unmeasured::InputTooLarge));
    }
    let input = "한글 message\n".repeat(600_000);
    let (output, _) = logs(Chunks(input.as_bytes(), 997));
    assert_eq!(output, "한글 message ×600000\n".as_bytes());
}

#[test]
fn large_log_output_write_and_flush_errors_reach_the_caller() {
    struct Broken(bool);
    impl io::Write for Broken {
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
    for invalid in [false, true] {
        let mut input = b"ERROR timeout\n".repeat(600_000);
        if invalid {
            input.push(0xff);
        }
        for flush in [false, true] {
            assert_eq!(
                filter_with_counter(Mode::Logs, &input[..], Broken(flush), |_| panic!(
                    "unmeasured"
                ))
                .unwrap_err()
                .kind(),
                io::ErrorKind::BrokenPipe
            );
        }
    }
}

#[test]
fn memory_stays_bounded_for_generated_long_lines() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "large_logs::bounded_memory_child", "--nocapture"])
        .env("TESSBIT_MEMORY_CHILD", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    print!("{}", String::from_utf8_lossy(&output.stdout));
}

#[test]
fn bounded_memory_child() {
    if std::env::var_os("TESSBIT_MEMORY_CHILD").is_none() {
        return;
    }
    struct Exact {
        long_remaining: u64,
        tail: &'static [u8],
        written: u64,
    }
    impl io::Write for Exact {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let prefix = bytes.len().min(self.long_remaining as usize);
            assert!(bytes[..prefix].iter().all(|&b| b == b'a'));
            self.long_remaining -= prefix as u64;
            let rest = &bytes[prefix..];
            assert!(self.tail.starts_with(rest));
            self.tail = &self.tail[rest.len()..];
            self.written += bytes.len() as u64;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut peaks = Vec::new();
    for size in [16 * 1024 * 1024, 128 * 1024 * 1024] {
        let baseline = LIVE.load(Ordering::Relaxed);
        PEAK.store(baseline, Ordering::Relaxed);
        let input = io::repeat(b'a')
            .take(size)
            .chain(&b"\nretry message\nretry message\n"[..]);
        let mut output = Exact {
            long_remaining: size,
            tail: "\nretry message ×2\n".as_bytes(),
            written: 0,
        };
        let result = filter_with_counter(Mode::Logs, input, &mut output, |_| {
            panic!("large logs must stay unmeasured")
        })
        .unwrap();
        assert_eq!(output.long_remaining, 0);
        assert!(output.tail.is_empty());
        assert_eq!(result.bytes.output_bytes, output.written);
        let peak = PEAK.load(Ordering::Relaxed) - baseline;
        assert!(peak < 24 * 1024 * 1024, "{size} input allocated {peak}");
        println!("generated input={size} peak live allocation above baseline={peak}");
        peaks.push(peak);
    }
    assert!(
        peaks[1].abs_diff(peaks[0]) < 1024 * 1024,
        "memory grew with input: {peaks:?}"
    );
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        process::{Command, Stdio},
        sync::{Arc, Barrier},
        thread,
    };

    struct Home(PathBuf);
    impl Home {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("tessbit-large-{label}-{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            fs::remove_dir(&self.0).expect("no raw log or account state may remain");
        }
    }

    #[test]
    fn file_limit_with_default_sigxfsz_and_pipe_returns_all_original_bytes() {
        run_cli(true);
    }

    #[test]
    fn unavailable_temp_directory_returns_all_original_bytes() {
        run_cli(false);
    }

    fn run_cli(file_limit: bool) {
        use std::{io::Write, os::unix::process::CommandExt};
        let home = Home::new(if file_limit { "limit" } else { "create" });
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
        command
            .args(["filter", "--mode", "logs"])
            .env_clear()
            .env("HOME", &home.0)
            .env("USERPROFILE", &home.0)
            .env(
                "TMPDIR",
                if file_limit {
                    home.0.clone()
                } else {
                    home.0.join("missing")
                },
            )
            .current_dir(&home.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if file_limit {
            unsafe {
                command.pre_exec(|| {
                    if libc::signal(libc::SIGXFSZ, libc::SIG_DFL) == libc::SIG_ERR {
                        return Err(io::Error::last_os_error());
                    }
                    let mut set = std::mem::zeroed();
                    libc::sigemptyset(&mut set);
                    libc::sigaddset(&mut set, libc::SIGXFSZ);
                    let error =
                        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
                    if error != 0 {
                        return Err(io::Error::from_raw_os_error(error));
                    }
                    let limit = libc::rlimit {
                        rlim_cur: 96 * 1024,
                        rlim_max: 96 * 1024,
                    };
                    if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    let core = libc::rlimit {
                        rlim_cur: 0,
                        rlim_max: 0,
                    };
                    if libc::setrlimit(libc::RLIMIT_CORE, &core) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let input = b"ERROR timeout\n".repeat(600_000);
        let expected = input.clone();
        let writer = thread::spawn(move || stdin.write_all(&input));
        let output = child.wait_with_output().unwrap();
        writer.join().unwrap().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{:?}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        assert_eq!(output.stdout.len(), 8_400_000);
        assert_eq!(output.stdout, expected);
    }

    #[test]
    fn caller_masks_pending_signals_and_other_thread_handling_survive_both_paths() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "large_logs::unix::signal_state_child",
                "--nocapture",
            ])
            .env("TESSBIT_SIGNAL_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn signal_state_child() {
        if std::env::var_os("TESSBIT_SIGNAL_CHILD").is_none() {
            return;
        }
        unsafe {
            let mut set = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGXFSZ);
            libc::sigaddset(&mut set, libc::SIGUSR1);
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()),
                0
            );
            assert_eq!(libc::raise(libc::SIGXFSZ), 0);
            let snapshot = || {
                let mut mask = std::mem::zeroed();
                let mut pending = std::mem::zeroed();
                let mut action: libc::sigaction = std::mem::zeroed();
                assert_eq!(
                    libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut mask),
                    0
                );
                assert_eq!(libc::sigpending(&mut pending), 0);
                assert_eq!(
                    libc::sigaction(libc::SIGXFSZ, std::ptr::null(), &mut action),
                    0
                );
                (
                    (1..128)
                        .map(|n| libc::sigismember(&mask, n))
                        .collect::<Vec<_>>(),
                    libc::sigismember(&pending, libc::SIGXFSZ),
                    action.sa_sigaction,
                )
            };
            let before = snapshot();
            let barrier = Arc::new(Barrier::new(2));
            let other = Arc::clone(&barrier);
            let thread = thread::spawn(move || {
                let mut set = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigaddset(&mut set, libc::SIGUSR1);
                assert_eq!(
                    libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()),
                    0
                );
                assert_eq!(libc::raise(libc::SIGUSR1), 0);
                other.wait();
                other.wait();
                let mut signal = 0;
                assert_eq!(libc::sigwait(&set, &mut signal), 0);
                assert_eq!(signal, libc::SIGUSR1);
            });
            barrier.wait();
            let input = b"ERROR timeout\n".repeat(600_000);
            assert_eq!(logs(&input[..]).0, "ERROR timeout ×600000\n".as_bytes());
            assert_eq!(snapshot(), before);
            let mut original = std::mem::zeroed();
            assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut original), 0);
            let limit = libc::rlimit {
                rlim_cur: 1024,
                rlim_max: original.rlim_max,
            };
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
            assert_eq!(logs(&input[..]).0, input);
            assert_eq!(snapshot(), before);
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &original), 0);
            barrier.wait();
            thread.join().unwrap();
        }
    }
}
