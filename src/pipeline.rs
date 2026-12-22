use std::{
    fmt::Arguments,
    io::{self, Read, Write},
    sync::atomic::{AtomicBool, Ordering},
};

static QUIET: AtomicBool = AtomicBool::new(false);

pub fn stage_input(pipeline: bool) -> Box<dyn Read> {
    outlive_interrupts();
    QUIET.store(pipeline, Ordering::Relaxed);
    match pipeline {
        #[cfg(unix)]
        true => Box::new(unix::StageInput::new()),
        _ => Box::new(io::stdin().lock()),
    }
}

pub fn nested_stage_input() -> Box<dyn Read> {
    #[cfg(unix)]
    unix::nest();
    stage_input(true)
}

pub fn warn(message: Arguments) {
    if !QUIET.load(Ordering::Relaxed) {
        let _ = writeln!(io::stderr().lock(), "{message}");
    }
}

#[cfg(unix)]
pub fn finish_stage(out: &mut impl Write) -> io::Result<()> {
    if unix::detached() {
        out.flush()?;
        unix::drain_in_background();
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn finish_stage(_: &mut impl Write) -> io::Result<()> {
    Ok(())
}

fn outlive_interrupts() {
    #[cfg(unix)]
    unsafe {
        if libc::isatty(libc::STDIN_FILENO) == 0 {
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::{
        fs::File,
        io::{self, Read},
        mem::ManuallyDrop,
        os::fd::FromRawFd,
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, Instant},
    };

    const CHECK_EVERY: Duration = Duration::from_millis(100);
    const BACKLOG_CAP: usize = 1 << 20;

    static DETACHED: AtomicBool = AtomicBool::new(false);
    static NESTED: AtomicBool = AtomicBool::new(false);

    pub fn nest() {
        NESTED.store(true, Ordering::Relaxed);
    }

    pub fn detached() -> bool {
        DETACHED.load(Ordering::Relaxed)
    }

    pub struct StageInput {
        checked: Instant,
        backlog: Option<usize>,
    }

    impl StageInput {
        pub fn new() -> Self {
            Self {
                checked: Instant::now(),
                backlog: None,
            }
        }
    }

    fn readable(timeout_ms: libc::c_int) -> io::Result<bool> {
        loop {
            let mut fd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            match unsafe { libc::poll(&mut fd, 1, timeout_ms) } {
                -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
                -1 => return Err(io::Error::last_os_error()),
                ready => return Ok(ready > 0),
            }
        }
    }

    fn read_stdin(buf: &mut [u8]) -> io::Result<usize> {
        let mut stdin = ManuallyDrop::new(unsafe { File::from_raw_fd(libc::STDIN_FILENO) });
        stdin.read(buf)
    }

    impl Read for StageInput {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            loop {
                if let Some(left) = self.backlog {
                    if left == 0 || !readable(0)? {
                        DETACHED.store(true, Ordering::Relaxed);
                        return Ok(0);
                    }
                    let limit = buf.len().min(left);
                    let read = read_stdin(&mut buf[..limit])?;
                    self.backlog = Some(left - read);
                    return Ok(read);
                }
                if self.checked.elapsed() >= CHECK_EVERY {
                    self.checked = Instant::now();
                    if !sibling_alive() {
                        self.backlog = Some(BACKLOG_CAP);
                        continue;
                    }
                }
                if readable(CHECK_EVERY.as_millis() as libc::c_int)? {
                    return read_stdin(buf);
                }
            }
        }
    }

    pub fn drain_in_background() {
        unsafe {
            if libc::fork() == 0 {
                let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
                libc::dup2(null, libc::STDOUT_FILENO);
                libc::dup2(null, libc::STDERR_FILENO);
                let mut buf = [0u8; 8192];
                while libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) > 0 {}
                libc::_exit(0);
            }
        }
    }

    fn sibling_alive() -> bool {
        let (mut me, mut parent) = unsafe { (libc::getpid(), libc::getppid()) };
        if NESTED.load(Ordering::Relaxed)
            && let Some(up) = parent_of(parent)
        {
            (me, parent) = (parent, up);
        }
        children(parent).into_iter().any(|pid| pid != me)
    }

    #[cfg(target_os = "macos")]
    fn parent_of(pid: libc::pid_t) -> Option<libc::pid_t> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        (written == size).then_some(info.pbi_ppid as libc::pid_t)
    }

    #[cfg(not(target_os = "macos"))]
    fn parent_of(pid: libc::pid_t) -> Option<libc::pid_t> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat[stat.rfind(')')? + 1..]
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    }

    #[cfg(target_os = "macos")]
    fn children(parent: libc::pid_t) -> Vec<libc::pid_t> {
        let mut pids = vec![0 as libc::pid_t; 256];
        let count = unsafe {
            libc::proc_listchildpids(
                parent,
                pids.as_mut_ptr().cast(),
                (pids.len() * size_of::<libc::pid_t>()) as libc::c_int,
            )
        };
        pids.truncate(count.max(0) as usize);
        pids.retain(|&pid| {
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let written = unsafe {
                libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
            };
            written == size && info.pbi_status != libc::SZOMB
        });
        pids
    }

    #[cfg(not(target_os = "macos"))]
    fn children(parent: libc::pid_t) -> Vec<libc::pid_t> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return vec![0];
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let pid: libc::pid_t = entry.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
                let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
                let state = fields.next()?;
                let ppid: libc::pid_t = fields.next()?.parse().ok()?;
                (ppid == parent && state != "Z").then_some(pid)
            })
            .collect()
    }
}
