use std::{
    fmt::Display,
    io::{self, Write},
};
use tessbit::{FilterStats, MeasurementStats, Report, ScopeStats, UsageStats};

pub fn stats(out: &mut impl Write, report: &Report) -> io::Result<()> {
    bytes_table(out, report)?;
    token_table(out, report)?;
    tokenizer_table(out, &report.measurements)?;
    if let Some(scopes) = &report.scopes {
        scope_table(out, scopes)?;
    }
    if !report.usage.is_empty() {
        usage_table(out, &report.usage)?;
    }
    Ok(())
}

fn bytes_table(out: &mut impl Write, report: &Report) -> io::Result<()> {
    writeln!(out, "Filter bytes")?;
    writeln!(
        out,
        "{:<10} {:<6} {:>7} {:>12} {:>12} {:>12} {:>8}",
        "Day (UTC)", "Mode", "Calls", "Input", "Output", "Saved", "Saved %"
    )?;
    for row in filters_then_total(report) {
        writeln!(
            out,
            "{:<10} {:<6} {:>7} {:>12} {:>12} {:>12} {:>7.2}%",
            or_dash(row.day.as_deref()),
            row.mode,
            row.calls,
            row.bytes.input_bytes,
            row.bytes.output_bytes,
            row.saved_bytes,
            row.savings_percent
        )?;
    }
    Ok(())
}

fn token_table(out: &mut impl Write, report: &Report) -> io::Result<()> {
    writeln!(out, "\nTool output token estimates")?;
    writeln!(out, "Measured calls only; '-' means unavailable.")?;
    writeln!(
        out,
        "{:<10} {:<6} {:>8} {:>10} {:>12} {:>12} {:>12} {:>8}",
        "Day (UTC)", "Mode", "Measured", "Unmeasured", "Input", "Output", "Saved", "Saved %"
    )?;
    for row in filters_then_total(report) {
        let tokens = &row.tokens;
        writeln!(
            out,
            "{:<10} {:<6} {:>8} {:>10} {:>12} {:>12} {:>12} {:>8}",
            or_dash(row.day.as_deref()),
            row.mode,
            tokens.measured_calls,
            tokens.unmeasured_calls,
            or_dash(tokens.input_tokens),
            or_dash(tokens.output_tokens),
            or_dash(tokens.saved_tokens),
            or_dash(tokens.savings_percent.map(|value| format!("{value:.2}%")))
        )?;
    }
    Ok(())
}

fn tokenizer_table(out: &mut impl Write, measurements: &[MeasurementStats]) -> io::Result<()> {
    writeln!(out, "\nTool output tokenizers (measured calls)")?;
    if measurements.is_empty() {
        return writeln!(out, "None recorded");
    }
    writeln!(
        out,
        "{:<10} {:<6} {:<20} {:<20} {:>8}",
        "Day (UTC)", "Mode", "Tokenizer", "Version", "Measured"
    )?;
    for row in measurements {
        writeln!(
            out,
            "{:<10} {:<6} {:<20} {:<20} {:>8}",
            or_dash(row.day.as_deref()),
            row.mode,
            row.tokenizer,
            row.tokenizer_version,
            row.tokens.measured_calls
        )?;
    }
    Ok(())
}

fn scope_table(out: &mut impl Write, scopes: &[ScopeStats]) -> io::Result<()> {
    writeln!(out, "\nScopes")?;
    writeln!(
        out,
        "{:<64} {:<64} {:>7} {:>12} {:>12} {:>12} {:>8}",
        "Scope", "Project", "Calls", "Input", "Output", "Saved", "Saved %"
    )?;
    for row in scopes {
        let total = &row.total;
        writeln!(
            out,
            "{:<64} {:<64} {:>7} {:>12} {:>12} {:>12} {:>7.2}%",
            row.scope_id,
            or_dash(row.project_id.as_deref()),
            total.calls,
            total.bytes.input_bytes,
            total.bytes.output_bytes,
            total.saved_bytes,
            total.savings_percent
        )?;
    }
    Ok(())
}

fn usage_table(out: &mut impl Write, usage: &[UsageStats]) -> io::Result<()> {
    writeln!(out, "\nReported tokens")?;
    for row in usage {
        let tokens = &row.tokens;
        writeln!(
            out,
            "{} {} {}  responses={} input={} cached={} uncached={} output={}",
            or_dash(row.day.as_deref()),
            or_dash(row.provider.as_deref()),
            or_dash(row.model.as_deref()),
            tokens.responses,
            or_dash(tokens.input_tokens),
            or_dash(tokens.cached_tokens),
            or_dash(tokens.uncached_tokens),
            or_dash(tokens.output_tokens)
        )?;
    }
    Ok(())
}

fn filters_then_total(report: &Report) -> impl Iterator<Item = &FilterStats> {
    report.filters.iter().chain([&report.total])
}

fn or_dash<T: Display>(value: Option<T>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| value.to_string())
}
