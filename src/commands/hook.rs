use super::{home, workspace};
use crate::{
    hooks::{self, install::Agent},
    installs,
};
use std::io::{self, Write};

fn ran(agent: Agent, store: bool) {
    if let Ok(home) = home() {
        let _ = installs::hook_ran(&home, agent, store);
    }
}

pub fn claude(store: bool, out: &mut impl Write) {
    if let Err(err) =
        workspace().and_then(|ws| hooks::claude::run(&ws, store, io::stdin().lock(), &mut *out))
    {
        eprintln!("tessbit: hook skipped: {err}");
    }
    ran(Agent::Claude, store);
}

pub fn codex(store: bool, out: &mut impl Write) {
    if let Err(err) = hooks::codex::run(store, io::stdin().lock(), out) {
        eprintln!("tessbit: hook skipped: {err}");
    }
    ran(Agent::Codex, store);
}
