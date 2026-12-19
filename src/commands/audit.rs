use super::home;
use std::{env, io::Write};
use tessbit::Result;

pub fn audit(days: u64, json: bool, out: &mut impl Write) -> Result<()> {
    crate::audit::run(
        &home()?,
        env::var_os("CLAUDE_CONFIG_DIR").map(Into::into),
        days,
        json,
        out,
    )
}
