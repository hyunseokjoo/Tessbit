use super::{stage_input, warn, workspace};
use crate::summarize::Summary;
use futures_executor::block_on;
use std::io::{self, Read, Write};
use tessbit::{FilterEngine, Filtered, Mode, Result, Workspace};

pub const REPEAT: &str = "repeat";
const LIMIT: u64 = 8 * 1024 * 1024;

pub fn repeated(
    ws: &Workspace,
    mode: Mode,
    session: &str,
    label: Option<&str>,
    input: &[u8],
    out: &mut impl Write,
) -> io::Result<Option<Filtered>> {
    let Some((agent, external)) = session.split_once(':') else {
        return Ok(None);
    };
    let policy = super::policy(ws);
    let shorter = |text: &[u8]| -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        policy.filter_with(mode, text, &mut out, tessbit::filter)?;
        Ok(out)
    };
    let plain = shorter(input)?.len();
    let accept = |text: &[u8]| shorter(text).is_ok_and(|out| out.len() < plain);
    let Ok(Some(replaced)) = block_on(ws.repeat(agent, external, label, input, accept)) else {
        return Ok(None);
    };
    let candidate = shorter(&replaced)?;
    let filtered = FilterEngine::new(&[&Summary(&candidate)]).filter(input, &mut *out)?;
    Ok(Some(filtered))
}

pub fn filter(
    mode: Mode,
    store: bool,
    pipeline: bool,
    session: Option<String>,
    label: Option<String>,
    out: &mut impl Write,
) -> Result<()> {
    let mut input = stage_input(pipeline);
    let (name, filtered) = if store {
        let input = {
            let mut bytes = Vec::new();
            input.read_to_end(&mut bytes)?;
            bytes
        };
        match workspace().and_then(|ws| block_on(ws.store_original(&input))) {
            Ok(reference) => {
                let filtered = super::filter(mode, &input[..], &mut *out)?;
                out.flush()?;
                eprintln!("tessbit: original stored; restore with: tessbit recall {reference}");
                (mode.name(), filtered)
            }
            Err(_) => {
                out.write_all(&input)?;
                out.flush()?;
                eprintln!("tessbit: original storage unavailable; returned original input");
                return Ok(());
            }
        }
    } else if let Some(session) = session {
        let mut bytes = Vec::new();
        input.by_ref().take(LIMIT + 1).read_to_end(&mut bytes)?;
        let repeated = match bytes.len() as u64 > LIMIT {
            true => None,
            false => workspace()
                .ok()
                .map(|ws| repeated(&ws, mode, &session, label.as_deref(), &bytes, &mut *out))
                .transpose()?
                .flatten(),
        };
        match repeated {
            Some(filtered) => (REPEAT, filtered),
            None => {
                let input = io::Cursor::new(bytes).chain(input);
                (mode.name(), super::filter(mode, input, &mut *out)?)
            }
        }
    } else {
        (mode.name(), super::filter(mode, input, &mut *out)?)
    };
    #[cfg(unix)]
    if crate::pipeline::detached() {
        out.flush()?;
        crate::pipeline::drain_in_background();
    }
    let recorded = workspace().and_then(|ws| match Mode::parse(name) {
        Some(mode) if pipeline => block_on(ws.record_reduction(mode, filtered)),
        Some(mode) => block_on(ws.record(mode, filtered)),
        None if filtered.bytes.output_bytes < filtered.bytes.input_bytes => {
            block_on(ws.record_as(name, filtered))
        }
        None => Ok(()),
    });
    if let Err(err) = recorded {
        warn(format_args!("tessbit: statistics unavailable: {err}"));
    }
    Ok(())
}
