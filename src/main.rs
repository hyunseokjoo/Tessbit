mod audit;
mod cli;
mod display;
mod gateway;
mod hooks;
#[cfg(unix)]
mod pipeline;
mod run;
mod summarize;

use cli::Command;
use futures_executor::block_on;
use serde::Serialize;
use std::{
    env,
    io::{self, Read, Write},
    process::ExitCode,
};
use tessbit::{
    Filtered, MeasurementStats, Mode, OptimizationStats, Report, Result, Workspace,
    bit_policy::{Bit, BitPolicy},
};

#[derive(Serialize)]
struct StatsJson<'a> {
    #[serde(flatten)]
    report: &'a Report,
    token_measurements: TokenMeasurements<'a>,
}

#[derive(Serialize)]
struct TokenMeasurements<'a> {
    schema_version: u32,
    total: &'a OptimizationStats,
    filters: Vec<FilterMeasurements<'a>>,
    groups: &'a [MeasurementStats],
}

#[derive(Serialize)]
struct FilterMeasurements<'a> {
    day: &'a Option<String>,
    mode: &'a str,
    #[serde(flatten)]
    tokens: &'a OptimizationStats,
}

fn write_stats_json(out: &mut impl Write, report: &Report) -> Result<()> {
    serde_json::to_writer(
        out,
        &StatsJson {
            report,
            token_measurements: TokenMeasurements {
                schema_version: 1,
                total: &report.total.tokens,
                filters: report
                    .filters
                    .iter()
                    .map(|filter| FilterMeasurements {
                        day: &filter.day,
                        mode: &filter.mode,
                        tokens: &filter.tokens,
                    })
                    .collect(),
                groups: &report.measurements,
            },
        },
    )?;
    Ok(())
}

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

static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn stage_input(pipeline: bool) -> Box<dyn Read> {
    outlive_interrupts();
    QUIET.store(pipeline, std::sync::atomic::Ordering::Relaxed);
    match pipeline {
        #[cfg(unix)]
        true => Box::new(pipeline::StageInput::new()),
        _ => Box::new(io::stdin().lock()),
    }
}

fn warn(message: std::fmt::Arguments) {
    if !QUIET.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = writeln!(io::stderr().lock(), "{message}");
    }
}

fn policy(ws: &Workspace) -> BitPolicy {
    block_on(ws.bit_policy()).unwrap_or_else(|err| {
        warn(format_args!("tessbit: bit policy unavailable: {err}"));
        BitPolicy::default()
    })
}

fn filter(mode: Mode, input: impl Read, mut out: impl Write) -> Result<Filtered> {
    let policy = match Bit::for_mode(mode) {
        None => BitPolicy::default(),
        Some(_) => workspace().map(|ws| policy(&ws)).unwrap_or_default(),
    };
    Ok(policy.filter_with(mode, input, &mut out, tessbit::filter)?)
}

fn run(command: Command) -> Result<u8> {
    let mut out = io::stdout().lock();
    match command {
        Command::Summarize(kind, file) => {
            summarize::run(kind, &file, io::stdin().lock(), &mut out)?;
        }
        Command::SummarizeStore { kind, pipeline } => {
            let mut input = stage_input(pipeline);
            let ws = workspace().ok();
            let fallback = kind.fallback().name();
            let (name, filtered) = summarize::stored(
                kind,
                &mut input,
                &mut out,
                |bytes| match ws.as_ref().map(|ws| block_on(ws.store_original(bytes))) {
                    Some(Ok(reference)) => Some(reference),
                    _ => {
                        warn(format_args!(
                            "tessbit: original storage unavailable; returned {fallback} output"
                        ));
                        None
                    }
                },
                |mode, input, out| filter(mode, input, out).map_err(io::Error::other),
            )?;
            #[cfg(unix)]
            if pipeline::detached() {
                out.flush()?;
                pipeline::drain_in_background();
            }
            if let Some(ws) = &ws
                && let Err(err) = block_on(ws.record_as(&name, filtered))
            {
                warn(format_args!("tessbit: statistics unavailable: {err}"));
            }
        }
        Command::Gateway(address) => gateway::run(address, workspace().ok(), &mut out)?,
        Command::Version => writeln!(out, "{}", cli::version(env!("CARGO_PKG_VERSION")))?,
        Command::Bit { name, enabled } => block_on(workspace()?.set_bit_enabled(&name, enabled))?,
        Command::Filter {
            mode,
            store,
            pipeline,
        } => {
            let mut input = stage_input(pipeline);
            let filtered = if store {
                let input = {
                    let mut bytes = Vec::new();
                    input.read_to_end(&mut bytes)?;
                    bytes
                };
                match workspace().and_then(|ws| block_on(ws.store_original(&input))) {
                    Ok(reference) => {
                        let filtered = filter(mode, &input[..], &mut out)?;
                        out.flush()?;
                        eprintln!(
                            "tessbit: original stored; restore with: tessbit recall {reference}"
                        );
                        filtered
                    }
                    Err(_) => {
                        out.write_all(&input)?;
                        out.flush()?;
                        eprintln!("tessbit: original storage unavailable; returned original input");
                        return Ok(0);
                    }
                }
            } else {
                filter(mode, input, &mut out)?
            };
            #[cfg(unix)]
            if pipeline::detached() {
                out.flush()?;
                pipeline::drain_in_background();
            }
            if let Err(err) = workspace().and_then(|ws| block_on(ws.record(mode, filtered))) {
                warn(format_args!("tessbit: statistics unavailable: {err}"));
            }
        }
        Command::HookClaude(store) => {
            if let Err(err) = workspace()
                .and_then(|ws| hooks::claude::run(&ws, store, io::stdin().lock(), &mut out))
            {
                eprintln!("tessbit: hook skipped: {err}");
            }
        }
        Command::HookCodex(store) => {
            if let Err(err) = hooks::codex::run(store, io::stdin().lock(), &mut out) {
                eprintln!("tessbit: hook skipped: {err}");
            }
        }
        Command::Run {
            program,
            args,
            store,
        } => {
            let code = run::run(&program, &args, &workspace()?, store, &mut out)?;
            out.flush()?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Command::Recall(reference) => out.write_all(&block_on(workspace()?.recall(&reference))?)?,
        Command::Forget(reference) => block_on(workspace()?.forget(&reference))?,
        Command::Stats { daily, json } => {
            let report = block_on(workspace()?.stats(daily))?;
            if json {
                write_stats_json(&mut out, &report)?;
                writeln!(out)?;
            } else {
                display::stats(&mut out, &report)?;
            }
        }
        Command::Audit { days, json } => audit::run(
            &home()?,
            env::var_os("CLAUDE_CONFIG_DIR").map(Into::into),
            days,
            json,
            &mut out,
        )?,
        Command::ImportUsage => {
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
        }
        Command::Init => {
            let ws = workspace()?;
            block_on(ws.init())?;
            writeln!(out, "Initialized {}", ws.scope_id())?;
        }
        Command::InitAgent(agent, store) => {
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
        }
        Command::DetachAgent(agent) => {
            let detached =
                hooks::install::detach(agent, &home()?).map_err(|err| err.to_string())?;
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
        }
        Command::MemoryAdd => {
            let mut body = Vec::new();
            io::stdin().lock().read_to_end(&mut body)?;
            let body = String::from_utf8(body).map_err(|_| "memory note must be UTF-8 text")?;
            writeln!(out, "{}", block_on(workspace()?.add_note(&body))?)?;
        }
        Command::MemorySearch(query) => {
            for (id, excerpt) in block_on(workspace()?.search_notes(&query))? {
                writeln!(out, "{id}\t{excerpt}")?;
            }
        }
        Command::MemorySwitch(name) => {
            block_on(workspace()?.switch_space(&name))?;
            writeln!(out, "Memory space: {name}")?;
        }
        Command::MemoryPin(id) => {
            block_on(workspace()?.pin_note(id))?;
            writeln!(out, "Pinned note: {id}")?;
        }
        Command::MemoryUnpin => {
            block_on(workspace()?.unpin_note())?;
            writeln!(out, "Pinned note: none")?;
        }
        Command::MemoryPreview => {
            if let Some(context) = block_on(workspace()?.pinned_context())? {
                writeln!(out, "{context}")?;
            }
        }
        Command::Status => {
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
        }
    }
    out.flush()?;
    Ok(0)
}

fn main() -> ExitCode {
    let Ok(command) = cli::parse(env::args_os().skip(1)) else {
        let modes = Mode::ALL.map(Mode::name).join("|");
        eprintln!(
            "Usage: tessbit --version | init [--agent claude|codex [--store]] | detach --agent claude|codex | status | memory add | memory search <query> | memory switch <name> | memory pin <id> | memory unpin | memory preview | usage import | stats [--daily] [--json] | audit [--days N] [--json] | bit enable|disable NAME | filter [--mode {modes}] [--store] [--pipeline] | recall <ref> | forget <ref> | run [--store] -- <program> [args...] | hook claude|codex [--store] | summarize <kind> --keep <new-file> | summarize --store <kind> [--pipeline] | gateway [--listen IP:PORT]"
        );
        return ExitCode::from(2);
    };
    match run(command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("tessbit: {e}");
            ExitCode::FAILURE
        }
    }
}
