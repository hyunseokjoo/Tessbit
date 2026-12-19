use super::{stage_input, warn, workspace};
use futures_executor::block_on;
use std::io::{Read, Write};
use tessbit::{Mode, Result};

pub fn filter(mode: Mode, store: bool, pipeline: bool, out: &mut impl Write) -> Result<()> {
    let mut input = stage_input(pipeline);
    let filtered = if store {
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
                filtered
            }
            Err(_) => {
                out.write_all(&input)?;
                out.flush()?;
                eprintln!("tessbit: original storage unavailable; returned original input");
                return Ok(());
            }
        }
    } else {
        super::filter(mode, input, &mut *out)?
    };
    #[cfg(unix)]
    if crate::pipeline::detached() {
        out.flush()?;
        crate::pipeline::drain_in_background();
    }
    let recorded = workspace().and_then(|ws| {
        if pipeline {
            block_on(ws.record_reduction(mode, filtered))
        } else {
            block_on(ws.record(mode, filtered))
        }
    });
    if let Err(err) = recorded {
        warn(format_args!("tessbit: statistics unavailable: {err}"));
    }
    Ok(())
}
