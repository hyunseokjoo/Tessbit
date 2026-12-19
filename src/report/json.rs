use serde::Serialize;
use std::io::Write;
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

pub fn write_stats_json(out: &mut impl Write, report: &Report) -> Result<()> {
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
