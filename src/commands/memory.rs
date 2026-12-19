use super::workspace;
use futures_executor::block_on;
use std::io::{self, Read, Write};
use tessbit::Result;

pub fn recall(reference: String, out: &mut impl Write) -> Result<()> {
    out.write_all(&block_on(workspace()?.recall(&reference))?)?;
    Ok(())
}

pub fn forget(reference: String) -> Result<()> {
    block_on(workspace()?.forget(&reference))
}

pub fn add(out: &mut impl Write) -> Result<()> {
    let mut body = Vec::new();
    io::stdin().lock().read_to_end(&mut body)?;
    let body = String::from_utf8(body).map_err(|_| "memory note must be UTF-8 text")?;
    writeln!(out, "{}", block_on(workspace()?.add_note(&body))?)?;
    Ok(())
}

pub fn search(query: String, out: &mut impl Write) -> Result<()> {
    for (id, excerpt) in block_on(workspace()?.search_notes(&query))? {
        writeln!(out, "{id}\t{excerpt}")?;
    }
    Ok(())
}

pub fn switch(name: String, out: &mut impl Write) -> Result<()> {
    block_on(workspace()?.switch_space(&name))?;
    writeln!(out, "Memory space: {name}")?;
    Ok(())
}

pub fn pin(id: i64, out: &mut impl Write) -> Result<()> {
    block_on(workspace()?.pin_note(id))?;
    writeln!(out, "Pinned note: {id}")?;
    Ok(())
}

pub fn unpin(out: &mut impl Write) -> Result<()> {
    block_on(workspace()?.unpin_note())?;
    writeln!(out, "Pinned note: none")?;
    Ok(())
}

pub fn preview(out: &mut impl Write) -> Result<()> {
    if let Some(context) = block_on(workspace()?.pinned_context())? {
        writeln!(out, "{context}")?;
    }
    Ok(())
}
