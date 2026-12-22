mod audit;
mod bit;
mod filter;
mod gateway;
mod hook;
mod init;
mod memory;
mod run;
mod stats;
mod summarize;

use crate::{
    cli::{self, Command},
    shrink::{self, policy},
};
use std::{
    env,
    io::{self, Read, Write},
};
use tessbit::{Filtered, Mode, Result, Workspace, bit_policy::Toggle};

fn home() -> Result<std::path::PathBuf> {
    Ok(
        env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .ok_or("home directory is unavailable")?
            .into(),
    )
}

fn workspace() -> Result<Workspace> {
    Workspace::new(&env::current_dir()?, &home()?)
}

fn filter(mode: Mode, input: impl Read, out: impl Write) -> Result<Filtered> {
    let ws = Toggle::for_mode(mode).and_then(|_| workspace().ok());
    Ok(shrink::filter(ws.as_ref(), mode, input, out)?)
}

pub fn run(command: Command) -> Result<u8> {
    let mut out = io::stdout().lock();
    match command {
        Command::Summarize(kind, file) => summarize::summarize(kind, file, &mut out)?,
        Command::SummarizeStore { kind, pipeline } => summarize::store(kind, pipeline, &mut out)?,
        Command::Gateway(address) => gateway::gateway(address, &mut out)?,
        Command::Version => writeln!(out, "{}", cli::version(env!("CARGO_PKG_VERSION")))?,
        Command::Bit { name, enabled } => bit::bit(name, enabled)?,
        Command::Filter {
            mode,
            store,
            pipeline,
            session,
            label,
            cap,
        } => {
            let code = filter::filter(mode, store, pipeline, session, label, cap, &mut out)?;
            out.flush()?;
            return Ok(code);
        }
        Command::HookClaude(store) => hook::claude(store, &mut out),
        Command::Relay => filter::relay(&mut out)?,
        Command::HookCodex(store) => hook::codex(store, &mut out),
        Command::Run {
            program,
            args,
            store,
        } => {
            let code = run::run(&program, &args, &workspace()?, store, &mut out)?;
            out.flush()?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Command::Recall(reference) => memory::recall(reference, &mut out)?,
        Command::Forget(reference) => memory::forget(reference)?,
        Command::Stats { daily, json, all } => stats::stats(daily, json, all, &mut out)?,
        Command::Audit {
            days,
            json,
            compare,
        } => audit::audit(days, compare, json, &mut out)?,
        Command::ImportUsage => stats::import_usage(&mut out)?,
        Command::Init => init::init(&mut out)?,
        Command::InitAgent(agent, store) => init::init_agent(agent, store, &mut out)?,
        Command::DetachAgent(agent) => init::detach_agent(agent, &mut out)?,
        Command::MemoryAdd => memory::add(&mut out)?,
        Command::MemorySearch(query) => memory::search(query, &mut out)?,
        Command::MemorySwitch(name) => memory::switch(name, &mut out)?,
        Command::MemoryPin(id) => memory::pin(id, &mut out)?,
        Command::MemoryUnpin => memory::unpin(&mut out)?,
        Command::MemoryPreview => memory::preview(&mut out)?,
        Command::Status => stats::status(&mut out)?,
    }
    out.flush()?;
    Ok(0)
}
