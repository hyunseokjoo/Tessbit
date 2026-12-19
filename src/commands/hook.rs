use super::workspace;
use crate::hooks;
use std::io::{self, Write};

pub fn claude(store: bool, out: &mut impl Write) {
    if let Err(err) =
        workspace().and_then(|ws| hooks::claude::run(&ws, store, io::stdin().lock(), &mut *out))
    {
        eprintln!("tessbit: hook skipped: {err}");
    }
}

pub fn codex(store: bool, out: &mut impl Write) {
    if let Err(err) = hooks::codex::run(store, io::stdin().lock(), out) {
        eprintln!("tessbit: hook skipped: {err}");
    }
}
