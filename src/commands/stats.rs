use super::workspace;
use crate::display;
use futures_executor::block_on;
use serde::Serialize;
use std::io::{self, Write};
use tessbit::{MeasurementStats, OptimizationStats, Report, Result};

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

pub fn stats(daily: bool, json: bool, out: &mut impl Write) -> Result<()> {
    let report = block_on(workspace()?.stats(daily))?;
    if json {
        write_stats_json(&mut *out, &report)?;
        writeln!(out)?;
    } else {
        display::stats(out, &report)?;
    }
    Ok(())
}

pub fn import_usage(out: &mut impl Write) -> Result<()> {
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
    Ok(())
}

pub fn status(out: &mut impl Write) -> Result<()> {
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
    Ok(())
}
