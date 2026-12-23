use super::workspace;
use crate::{
    pipeline::{finish_stage, nested_stage_input, stage_input, warn},
    shrink,
    trailer::{self, Ending, STDERR, Trailed},
};
use futures_executor::block_on;
use std::io::{self, Read, Write};
use tessbit::{MAX_INPUT, Mode, Result, restore_hint};

pub fn relay(out: &mut impl Write) -> Result<()> {
    if io::copy(&mut nested_stage_input(), out)? > 0 {
        out.write_all(STDERR)?;
    }
    out.flush()?;
    finish_stage(out)?;
    Ok(())
}

pub fn filter(
    mode: Mode,
    store: bool,
    pipeline: bool,
    session: Option<String>,
    label: Option<String>,
    cap: bool,
    out: &mut impl Write,
) -> Result<u8> {
    let mut input = stage_input(pipeline);
    let mut status = 0;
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
                eprint!("{}", restore_hint(&reference));
                (mode.name(), filtered)
            }
            Err(_) => {
                out.write_all(&input)?;
                out.flush()?;
                eprintln!("tessbit: original storage unavailable; returned original input");
                return Ok(0);
            }
        }
    } else if cap || session.is_some() {
        let mut bytes = Vec::new();
        input.by_ref().take(MAX_INPUT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_INPUT {
            let input = io::Cursor::new(bytes).chain(input);
            if cap {
                let mut input = Trailed::new(input);
                let filtered = super::filter(mode, &mut input, &mut *out)?;
                status = input.status();
                (mode.name(), filtered)
            } else {
                (mode.name(), super::filter(mode, input, &mut *out)?)
            }
        } else {
            let ending = match cap {
                true => trailer::strip(&mut bytes),
                false => Ending::default(),
            };
            status = ending.status;
            let ws = workspace().ok();
            shrink::shrink(
                ws.as_ref(),
                shrink::Filters { mode, blocks: &[] },
                session.as_deref().map(|id| shrink::Session {
                    id,
                    label: label.as_deref(),
                    transcript: None,
                }),
                &bytes,
                ending.clean,
                &mut *out,
            )?
        }
    } else {
        (mode.name(), super::filter(mode, input, &mut *out)?)
    };
    finish_stage(out)?;
    let recorded = workspace().and_then(|ws| shrink::record(&ws, name, filtered, pipeline));
    if let Err(err) = recorded {
        warn(format_args!("tessbit: statistics unavailable: {err}"));
    }
    Ok(status)
}
