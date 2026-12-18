mod cli;
mod display;
mod gateway;

use cli::Command;
use futures_executor::block_on;
use std::{
    env,
    io::{self, Write},
    process::ExitCode,
};
use tessbit::{Result, Workspace};

fn workspace() -> Result<Workspace> {
    let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok_or("home directory is unavailable")?;
    Workspace::new(&env::current_dir()?, home.as_ref())
}

fn run(command: Command) -> Result<()> {
    let mut out = io::stdout().lock();
    match command {
        Command::Gateway(address) => gateway::run(address, &mut out)?,
        Command::Version => writeln!(out, "{}", cli::version(env!("CARGO_PKG_VERSION")))?,
        Command::Filter(mode) => {
            let filtered = tessbit::filter(mode, io::stdin().lock(), &mut out)?;
            if let Err(err) = workspace().and_then(|ws| block_on(ws.record(mode, filtered))) {
                let _ = writeln!(
                    io::stderr().lock(),
                    "tessbit: statistics unavailable: {err}"
                );
            }
        }
        Command::Stats { daily, json } => {
            let report = block_on(workspace()?.stats(daily))?;
            if json {
                serde_json::to_writer(&mut out, &report)?;
                writeln!(out)?;
            } else {
                display::stats(&mut out, &report)?;
            }
        }
        Command::ImportUsage => {
            let response = serde_json::from_reader(io::stdin().lock())
                .map_err(|_| "expected a single JSON response with id and usage")?;
            let imported = block_on(workspace()?.import(&response))?;
            writeln!(
                out,
                "{}",
                if imported {
                    "Imported"
                } else {
                    "Already imported"
                }
            )?;
        }
        Command::Init => {
            let ws = workspace()?;
            block_on(ws.init())?;
            writeln!(out, "Initialized {}", ws.scope_id())?;
        }
        Command::Status => {
            let ws = workspace()?;
            writeln!(
                out,
                "Scope: {}\nInitialized: {}",
                ws.scope_id(),
                block_on(ws.initialized())?
            )?;
        }
    }
    out.flush()?;
    Ok(())
}

fn main() -> ExitCode {
    let Ok(command) = cli::parse(env::args_os().skip(1)) else {
        eprintln!(
            "Usage: tessbit --version | init | status | usage import | stats [--daily] [--json] | filter [--mode pass|logs|json] | gateway [--listen IP:PORT]"
        );
        return ExitCode::from(2);
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tessbit: {e}");
            ExitCode::FAILURE
        }
    }
}
