mod audit;
mod cli;
mod commands;
mod gateway;
mod hooks;
mod installs;
#[cfg(unix)]
mod pipeline;
mod report;
mod summarize;

use std::{env, process::ExitCode};
use tessbit::Mode;

fn outlive_interrupts() {
    #[cfg(unix)]
    unsafe {
        if libc::isatty(libc::STDIN_FILENO) == 0 {
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
}

fn main() -> ExitCode {
    let Ok(command) = cli::parse(env::args_os().skip(1)) else {
        let modes = Mode::ALL.map(Mode::name).join("|");
        eprintln!(
            "Usage: tessbit --version | init [--agent claude|codex [--store]] | detach --agent claude|codex | status | memory add | memory search <query> | memory switch <name> | memory pin <id> | memory unpin | memory preview | usage import | stats [--daily] [--json] [--all] | audit [--days N] [--json] [--compare COMMIT|VERSION|TIME] | bit enable|disable NAME | filter [--mode {modes}] [--store | --session AGENT:ID [--label TEXT]] [--pipeline] [--cap] | filter --stderr --pipeline | recall <ref> | forget <ref> | run [--store] -- <program> [args...] | hook claude|codex [--store] | summarize <kind> --keep <new-file> | summarize --store <kind> [--pipeline] | gateway [--listen IP:PORT]"
        );
        return ExitCode::from(2);
    };
    match commands::run(command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("tessbit: {e}");
            ExitCode::FAILURE
        }
    }
}
