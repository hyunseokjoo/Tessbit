mod audit;
mod cli;
mod commands;
mod gateway;
mod hooks;
mod installs;
mod pipeline;
mod report;
mod shrink;
mod summarize;
mod trailer;
mod transcript;

use std::{env, process::ExitCode};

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
