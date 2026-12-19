//! Input from the preceding stage of a shell pipeline (`<cmd> | tessbit filter
//! --pipeline`), used by agent hooks (#177).
//!
//! A command that starts a background process (`server &`) leaves that process
//! holding the pipe, so waiting for EOF would block until the server exits,
//! while the shell without tessbit returns as soon as the command does. Here the
//! input instead ends once the shell that runs both stages has no other live
//! child, that is, the producing stage has exited: what is already buffered in
//! the pipe is read (up to a cap, since a background writer may keep adding),
//! then the input ends even if the pipe is still busy.

use std::{
    io::{self, Read},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

// ponytail: the producer is checked at most every 100 ms, one process-table
// scan each; a faster check would cost more scans on chatty commands.
const CHECK_EVERY: Duration = Duration::from_millis(100);
// After the producer exits, the pipe may still hold its last output plus
// whatever a background writer adds; read at most this much more.
const BACKLOG_CAP: usize = 1 << 20;

// The input ended because the producing stage exited while something else
// still held the pipe open.
static DETACHED: AtomicBool = AtomicBool::new(false);

pub fn detached() -> bool {
    DETACHED.load(Ordering::Relaxed)
}

pub struct StageInput {
    checked: Instant,
    /// Bytes still allowed from the backlog once the producer has exited.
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

/// Wait up to `timeout_ms` for stdin to become readable (or hit EOF).
fn readable(timeout_ms: libc::c_int) -> io::Result<bool> {
    loop {
        let mut fd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd for the duration of the call.
        match unsafe { libc::poll(&mut fd, 1, timeout_ms) } {
            -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            -1 => return Err(io::Error::last_os_error()),
            ready => return Ok(ready > 0),
        }
    }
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
                let read = io::stdin().read(&mut buf[..limit])?;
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
                return io::stdin().read(buf);
            }
        }
    }
}

/// Keep reading and discarding the pipe in a detached child, so a background
/// process that still writes to it is not killed by SIGPIPE once we exit.
pub fn drain_in_background() {
    // SAFETY: the child only calls async-signal-safe functions (open, dup2,
    // read, _exit) before exiting.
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

/// Whether our parent (the shell running the pipeline) has a live child other
/// than us: the producing stage. A background process the stage started is
/// its child, not the shell's, and does not count.
fn sibling_alive() -> bool {
    // SAFETY: plain syscalls without pointers.
    let (me, parent) = unsafe { (libc::getpid(), libc::getppid()) };
    children(parent).into_iter().any(|pid| pid != me)
}

/// Live (non-zombie) children of `parent`.
#[cfg(target_os = "macos")]
fn children(parent: libc::pid_t) -> Vec<libc::pid_t> {
    let mut pids = vec![0 as libc::pid_t; 256];
    // SAFETY: the buffer and its byte size match; proc_listchildpids returns the
    // number of pids written.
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
        // SAFETY: `info` is a proc_bsdinfo of exactly `size` bytes.
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        written == size && info.pbi_status != libc::SZOMB
    });
    pids
}

/// Live (non-zombie) children of `parent`.
#[cfg(not(target_os = "macos"))]
fn children(parent: libc::pid_t) -> Vec<libc::pid_t> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        // Without a process table, never end early; EOF still ends the input.
        return vec![0];
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: libc::pid_t = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            // "pid (comm) state ppid ..."; comm may contain spaces and ')'.
            let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
            let state = fields.next()?;
            let ppid: libc::pid_t = fields.next()?.parse().ok()?;
            (ppid == parent && state != "Z").then_some(pid)
        })
        .collect()
}
