use futures_executor::block_on;
use std::{
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    process::{ChildStdout, Command, ExitStatus, Stdio},
};
use tessbit::{Filtered, Mode, Result, Workspace};

pub fn run(
    program: &OsStr,
    args: &[OsString],
    workspace: &Workspace,
    store: bool,
    output: impl Write,
) -> Result<i32> {
    if !store {
        return run_with_filter(program, args, workspace, output, tessbit::filter);
    }
    let mut notice = None;
    let code = run_with_filter(
        program,
        args,
        workspace,
        output,
        |mode, input, mut output| {
            let mut bytes = Vec::new();
            let mut input = input.take(LIMIT + 1);
            input.read_to_end(&mut bytes)?;
            let input = input.into_inner();
            if bytes.len() as u64 > LIMIT {
                return tessbit::filter(mode, io::Cursor::new(bytes).chain(input), output);
            }
            let mut filtered_bytes = Vec::new();
            let filtered = tessbit::filter(mode, &bytes[..], &mut filtered_bytes)?;
            let gain = tessbit::count_tokens(&notice_line(PLACEHOLDER)).is_ok_and(|cost| {
                filtered
                    .tokens
                    .as_ref()
                    .is_ok_and(|t| t.input_tokens > t.output_tokens + cost)
            });
            if !gain {
                output.write_all(&filtered_bytes)?;
                return Ok(filtered);
            }
            let Ok(reference) = block_on(workspace.store_original(&bytes)) else {
                eprintln!("tessbit: original storage unavailable; returned original output");
                return tessbit::filter(Mode::Pass, &bytes[..], output);
            };
            output.write_all(&filtered_bytes)?;
            notice = Some(notice_line(&reference));
            Ok(filtered)
        },
    )?;
    if let Some(line) = notice {
        eprint!("{line}");
    }
    Ok(code)
}

const LIMIT: u64 = 8 * 1024 * 1024;
const PLACEHOLDER: &str = "orig_000000000000";

fn notice_line(reference: &str) -> String {
    format!("tessbit: original stored; restore with: tessbit recall {reference}\n")
}

fn run_with_filter<W: Write>(
    program: &OsStr,
    args: &[OsString],
    workspace: &Workspace,
    output: W,
    enabled_filter: impl FnOnce(Mode, ChildStdout, W) -> io::Result<Filtered>,
) -> Result<i32> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit());
    let policy = crate::commands::policy(workspace);
    let mut applied_mode = Mode::Pass;
    let mut filtered = None;
    let code = execute(&mut command, output, |input, output| {
        filtered = Some(
            policy.filter_with(Mode::Logs, input, output, |mode, input, output| {
                applied_mode = mode;
                enabled_filter(mode, input, output)
            })?,
        );
        Ok(())
    })?;
    if let Some(filtered) = filtered
        && let Err(error) = block_on(workspace.record(applied_mode, filtered))
    {
        eprintln!("tessbit: statistics unavailable: {error}");
    }
    Ok(code)
}

fn execute<W: Write>(
    command: &mut Command,
    output: W,
    process_stdout: impl FnOnce(ChildStdout, W) -> Result<()>,
) -> Result<i32> {
    #[cfg(unix)]
    forward::install();
    let mut child = match command.stdout(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(127),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return Ok(126),
        Err(error) => return Err(error.into()),
    };
    #[cfg(unix)]
    forward::to(child.id());
    let stdout = child.stdout.take().expect("stdout was piped");
    if let Err(error) = process_stdout(stdout, output) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(exit_code(child.wait()?))
}

#[cfg(unix)]
mod forward {
    use std::sync::atomic::{AtomicI32, Ordering};

    static CHILD: AtomicI32 = AtomicI32::new(0);
    static PENDING: AtomicI32 = AtomicI32::new(0);
    const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

    extern "C" fn handle(signal: libc::c_int) {
        match CHILD.load(Ordering::SeqCst) {
            0 => PENDING.store(signal, Ordering::SeqCst),
            pid => unsafe {
                libc::kill(pid, signal);
            },
        }
    }

    pub(super) fn install() {
        for signal in SIGNALS {
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handle as extern "C" fn(libc::c_int) as usize;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }

    pub(super) fn to(pid: u32) {
        let pid = pid as i32;
        CHILD.store(pid, Ordering::SeqCst);
        let signal = PENDING.swap(0, Ordering::SeqCst);
        if signal != 0 {
            unsafe {
                libc::kill(pid, signal);
            }
        }
    }
}

fn exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{self, Read},
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
    };

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "tessbit-run-module-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn shell(&self, script: &str) -> Command {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", script, "synthetic-child"])
                .env_clear()
                .env("HOME", &self.0)
                .env("USERPROFILE", &self.0)
                .current_dir(&self.0)
                .stdin(Stdio::null())
                .stderr(Stdio::null());
            command
        }

        fn workspace(&self) -> Workspace {
            let workspace = Workspace::new(&self.0, &self.0).unwrap();
            block_on(workspace.init()).unwrap();
            workspace
        }

        fn args(&self, script: &str) -> Vec<OsString> {
            vec![
                "-c".into(),
                script.into(),
                "synthetic-child".into(),
                self.0.as_os_str().to_owned(),
            ]
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn pass(mut input: impl Read, mut output: impl Write) -> Result<()> {
        io::copy(&mut input, &mut output)?;
        output.flush()?;
        Ok(())
    }

    fn assert_record(workspace: &Workspace, mode: &str, input: usize, output: usize) {
        let report = block_on(workspace.stats(false, false)).unwrap();
        assert_eq!(report.total.calls, 1);
        assert_eq!(report.total.bytes.input_bytes, input as u64);
        assert_eq!(report.total.bytes.output_bytes, output as u64);
        assert_eq!(report.filters.len(), 1);
        assert_eq!(report.filters[0].mode, mode);
        assert_eq!(report.filters[0].calls, 1);
    }

    #[test]
    fn real_policy_enabled_runs_child_and_filter_once_and_records_exit_seven() {
        let sandbox = Sandbox::new();
        let workspace = sandbox.workspace();
        let args = sandbox.args(
            "printf 'once\\n' >> \"$1/executions\"; \
             printf 'repeated long line\\nrepeated long line\\nrepeated long line\\n'; exit 7",
        );
        let callback = sandbox.0.join("enabled-callback");
        let mut output = Vec::new();
        let code = run_with_filter(
            OsStr::new("/bin/sh"),
            &args,
            &workspace,
            &mut output,
            |mode, input, output| {
                let mut marker = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&callback)?;
                writeln!(marker, "once")?;
                tessbit::filter(mode, input, output)
            },
        )
        .unwrap();
        assert_eq!(code, 7);
        assert_eq!(output, "repeated long line ×3\n".as_bytes());
        assert_eq!(fs::read(sandbox.0.join("executions")).unwrap(), b"once\n");
        assert_eq!(fs::read(callback).unwrap(), b"once\n");
        assert_record(
            &workspace,
            "logs",
            "repeated long line\n".len() * 3,
            output.len(),
        );
    }

    #[test]
    fn real_policy_disabled_skips_callback_and_records_original_once_as_pass() {
        let sandbox = Sandbox::new();
        let workspace = sandbox.workspace();
        block_on(workspace.set_bit_enabled("compression.logs", false)).unwrap();
        let args = sandbox.args(
            "printf 'once\\n' >> \"$1/executions\"; \
             printf 'repeated long line\\nrepeated long line\\n\\377\\000'; exit 7",
        );
        let callback = sandbox.0.join("enabled-callback");
        let mut output = Vec::new();
        let code = run_with_filter(
            OsStr::new("/bin/sh"),
            &args,
            &workspace,
            &mut output,
            |mode, input, output| {
                fs::write(&callback, b"unexpected enabled callback")?;
                tessbit::filter(mode, input, output)
            },
        )
        .unwrap();
        let expected = b"repeated long line\nrepeated long line\n\xff\x00";
        assert_eq!(code, 7);
        assert_eq!(output, expected);
        assert!(!callback.exists());
        assert_eq!(fs::read(sandbox.0.join("executions")).unwrap(), b"once\n");
        assert_record(&workspace, "pass", expected.len(), expected.len());
        let report = block_on(workspace.stats(false, false)).unwrap();
        assert_eq!(report.total.tokens.measured_calls, 0);
        assert_eq!(report.total.tokens.unmeasured_calls, 1);
    }

    #[test]
    fn real_policy_missing_executable_has_no_record() {
        let sandbox = Sandbox::new();
        let workspace = sandbox.workspace();
        let mut output = Vec::new();
        assert_eq!(
            run(
                sandbox.0.join("missing").as_os_str(),
                &[],
                &workspace,
                false,
                &mut output
            )
            .unwrap(),
            127
        );
        assert!(output.is_empty());
        assert_eq!(
            block_on(workspace.stats(false, false)).unwrap().total.calls,
            0
        );
    }

    #[test]
    fn real_policy_output_failure_has_no_record() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let sandbox = Sandbox::new();
        let workspace = sandbox.workspace();
        let args = sandbox.args("printf 'payload\\n'");
        assert!(run(OsStr::new("/bin/sh"), &args, &workspace, false, Broken).is_err());
        assert_eq!(
            block_on(workspace.stats(false, false)).unwrap().total.calls,
            0
        );
    }

    #[test]
    fn literal_arguments_include_spaces_metacharacters_and_empty_values() {
        let sandbox = Sandbox::new();
        let mut command = sandbox.shell("printf '<%s>\\n' \"$@\"");
        let args = [
            "two words",
            "$HOME;$(touch injected)`pwd`*",
            "",
            "-n",
            "한글",
        ];
        command.args(args);
        let mut output = Vec::new();
        assert_eq!(execute(&mut command, &mut output, pass).unwrap(), 0);
        let expected = args.map(|arg| format!("<{arg}>\n")).concat();
        assert_eq!(output, expected.as_bytes());
        assert!(!sandbox.0.join("injected").exists());
    }

    #[test]
    fn missing_executable_is_127_without_filtering() {
        let sandbox = Sandbox::new();
        let mut command = Command::new(sandbox.0.join("does-not-exist"));
        let mut output = Vec::new();
        let code = execute(&mut command, &mut output, |_, _| {
            panic!("a failed spawn has no stdout to filter")
        })
        .unwrap();
        assert_eq!(code, 127);
        assert!(output.is_empty());
    }

    #[test]
    fn disabled_policy_pass_preserves_repetitions_and_binary_bytes() {
        let sandbox = Sandbox::new();
        let mut command = sandbox.shell("printf 'repeated line\\nrepeated line\\n\\377\\000'");
        let mut output = Vec::new();
        assert_eq!(execute(&mut command, &mut output, pass).unwrap(), 0);
        assert_eq!(output, b"repeated line\nrepeated line\n\xff\x00");
    }

    #[test]
    fn executes_once_and_preserves_exit_seven() {
        let sandbox = Sandbox::new();
        let mut command =
            sandbox.shell("printf 'once\\n' >> executions; printf 'payload\\n'; exit 7");
        let mut output = Vec::new();
        assert_eq!(execute(&mut command, &mut output, pass).unwrap(), 7);
        assert_eq!(output, b"payload\n");
        assert_eq!(fs::read(sandbox.0.join("executions")).unwrap(), b"once\n");
    }

    #[test]
    fn retains_command_directory_and_stdin() {
        let sandbox = Sandbox::new();
        let input = sandbox.0.join("stdin");
        fs::write(&input, b"literal $HOME; * \\ text\n").unwrap();
        let mut command =
            sandbox.shell("printf '%s\\n' \"$PWD\"; IFS= read -r line; printf '%s\\n' \"$line\"");
        command.stdin(fs::File::open(input).unwrap());
        let mut output = Vec::new();
        assert_eq!(execute(&mut command, &mut output, pass).unwrap(), 0);
        let expected = format!(
            "{}\nliteral $HOME; * \\ text\n",
            sandbox.0.canonicalize().unwrap().display()
        );
        assert_eq!(output, expected.as_bytes());
    }

    #[test]
    fn logs_preserve_distinct_cargo_test_success_names() {
        let sandbox = Sandbox::new();
        let mut command =
            sandbox.shell("printf 'test alpha ... ok\\ntest beta ... ok\\ntest gamma ... ok\\n'");
        let mut output = Vec::new();
        let code = execute(&mut command, &mut output, |input, output| {
            tessbit::filter(Mode::Logs, input, output)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            output,
            b"test alpha ... ok\ntest beta ... ok\ntest gamma ... ok\n"
        );
    }

    fn stored(workspace: &Workspace, count: usize) -> Vec<String> {
        (0..count)
            .map(|i| block_on(workspace.store_original(format!("kept {i}\n").as_bytes())).unwrap())
            .collect()
    }

    fn all_recallable(workspace: &Workspace, references: &[String]) -> bool {
        references
            .iter()
            .all(|r| block_on(workspace.recall(r)).is_ok())
    }

    #[test]
    fn a_store_run_without_gain_keeps_every_earlier_original() {
        let sandbox = Sandbox::new();
        let workspace = sandbox.workspace();
        let references = stored(&workspace, 256);
        let args = sandbox.args("printf 'one short line\\n'");
        let mut output = Vec::new();
        assert_eq!(
            run(OsStr::new("/bin/sh"), &args, &workspace, true, &mut output).unwrap(),
            0
        );
        assert_eq!(output, b"one short line\n");
        assert!(all_recallable(&workspace, &references));
    }

    #[test]
    fn a_store_run_over_the_limit_keeps_every_earlier_original() {
        let sandbox = Sandbox::new();
        let workspace = sandbox.workspace();
        let references = stored(&workspace, 3);
        let args = sandbox.args("head -c 70000000 /dev/urandom");
        let mut output = Vec::new();
        assert_eq!(
            run(OsStr::new("/bin/sh"), &args, &workspace, true, &mut output).unwrap(),
            0
        );
        assert_eq!(output.len(), 70_000_000);
        assert!(all_recallable(&workspace, &references));
    }
}
