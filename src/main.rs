mod audit;
mod cli;
mod commands;
mod gateway;
mod hooks;
mod installs;
#[cfg(unix)]
mod pipeline;
mod report;
mod summarize;
mod trailer;

use std::{env, process::ExitCode};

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

fn main() -> ExitCode {
    let Ok(command) = cli::parse(env::args_os().skip(1)) else {
        eprintln!("{}", cli::usage());
        return ExitCode::from(2);
    };
    match commands::run(command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("tessbit: {e}");
            ExitCode::FAILURE
        }
    }
}
