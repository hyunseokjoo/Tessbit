use super::{filter, workspace};
use crate::{
    pipeline::{finish_stage, stage_input, warn},
    summarize::Kind,
};
use futures_executor::block_on;
use std::{
    ffi::OsString,
    io::{self, Write},
};
use tessbit::Result;

pub fn summarize(kind: Kind, file: OsString, out: &mut impl Write) -> Result<()> {
    crate::summarize::run(kind, &file, io::stdin().lock(), out)?;
    Ok(())
}

pub fn store(kind: Kind, pipeline: bool, mut out: &mut impl Write) -> Result<()> {
    let mut input = stage_input(pipeline);
    let ws = workspace().ok();
    let mut unsaved = false;
    let (name, filtered) = crate::summarize::stored(
        kind,
        &mut input,
        &mut out,
        |bytes| match ws.as_ref().map(|ws| block_on(ws.store_original(bytes))) {
            Some(Ok(reference)) => Some(reference),
            _ => {
                unsaved = true;
                None
            }
        },
        |mode, input, out| filter(mode, input, out).map_err(io::Error::other),
    )?;
    if unsaved {
        warn(format_args!(
            "tessbit: original storage unavailable; returned {name} output"
        ));
    }
    finish_stage(out)?;
    if let Some(ws) = &ws
        && let Err(err) = block_on(ws.record_as(&name, filtered))
    {
        warn(format_args!("tessbit: statistics unavailable: {err}"));
    }
    Ok(())
}
