use super::workspace;
use crate::report::{json, text};
use futures_executor::block_on;
use std::io::{self, Write};
use tessbit::Result;

pub fn stats(daily: bool, json: bool, all: bool, out: &mut impl Write) -> Result<()> {
    let report = block_on(workspace()?.stats(daily, all))?;
    if json {
        json::write_stats_json(&mut *out, &report)?;
        writeln!(out)?;
    } else {
        text::stats(out, &report)?;
    }
    Ok(())
}

pub fn import_usage(out: &mut impl Write) -> Result<()> {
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
    Ok(())
}

pub fn status(out: &mut impl Write) -> Result<()> {
    let ws = workspace()?;
    writeln!(
        out,
        "Scope: {}\nInitialized: {}",
        ws.scope_id(),
        block_on(ws.initialized())?
    )?;
    if let Some((space, pin)) = block_on(ws.memory_selection())? {
        let pin = pin.map_or("none".to_owned(), |id| id.to_string());
        writeln!(out, "Memory space: {space}\nPinned note: {pin}")?;
    }
    Ok(())
}
