use super::{home, init::history, workspace};
use crate::installs;
use futures_executor::block_on;
use tessbit::Result;

pub fn bit(name: String, enabled: bool) -> Result<()> {
    let ws = workspace()?;
    block_on(ws.set_bit_enabled(&name, enabled))?;
    history(installs::bit_changed(
        &home()?,
        ws.scope_id(),
        &name,
        enabled,
    ));
    Ok(())
}
