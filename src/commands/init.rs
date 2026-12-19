use super::{home, workspace};
use crate::hooks;
use futures_executor::block_on;
use std::{env, io::Write};
use tessbit::Result;

pub fn init(out: &mut impl Write) -> Result<()> {
    let ws = workspace()?;
    block_on(ws.init())?;
    writeln!(out, "Initialized {}", ws.scope_id())?;
    Ok(())
}

pub fn init_agent(agent: hooks::install::Agent, store: bool, out: &mut impl Write) -> Result<()> {
    hooks::install::check_version(agent).map_err(|err| err.to_string())?;
    let ws = workspace()?;
    block_on(ws.init())?;
    writeln!(out, "Initialized {}", ws.scope_id())?;
    let label = agent.label();
    match hooks::install::register(agent, &home()?, &env::current_exe()?, store)
        .map_err(|err| err.to_string())?
    {
        hooks::install::Registered::Added(path) => {
            writeln!(out, "Registered the {label} hook in {}", path.display())?
        }
        hooks::install::Registered::Already(path) => writeln!(
            out,
            "The {label} hook is already registered in {}",
            path.display()
        )?,
    }
    if agent == hooks::install::Agent::Codex {
        writeln!(
            out,
            "Codex runs a new hook only after you trust it: open Codex and review it in /hooks"
        )?;
    }
    Ok(())
}

pub fn detach_agent(agent: hooks::install::Agent, out: &mut impl Write) -> Result<()> {
    let detached = hooks::install::detach(agent, &home()?).map_err(|err| err.to_string())?;
    writeln!(
        out,
        "Removed {} {} entries registered by tessbit",
        detached.removed,
        agent.label()
    )?;
    if agent == hooks::install::Agent::Codex && detached.removed > 0 {
        writeln!(
            out,
            "Codex keys hook trust by position: review any hooks listed after it again in /hooks"
        )?;
    }
    if detached.kept > 0 {
        eprintln!(
            "tessbit: kept {} registered entries that were changed after registration",
            detached.kept
        );
    }
    Ok(())
}
