use std::io::{self, Write};
use tessbit::Report;

pub fn stats(out: &mut impl Write, report: &Report) -> io::Result<()> {
    writeln!(out, "Filter bytes")?;
    writeln!(
        out,
        "{:<10} {:<6} {:>7} {:>12} {:>12} {:>12} {:>8}",
        "Day (UTC)", "Mode", "Calls", "Input", "Output", "Saved", "Saved %"
    )?;
    for row in report.filters.iter().chain([&report.total]) {
        writeln!(
            out,
            "{:<10} {:<6} {:>7} {:>12} {:>12} {:>12} {:>7.2}%",
            row.day.as_deref().unwrap_or("-"),
            row.mode,
            row.calls,
            row.bytes.input_bytes,
            row.bytes.output_bytes,
            row.saved_bytes,
            row.savings_percent
        )?;
    }

    fn show<T: std::fmt::Display>(value: Option<T>) -> String {
        value.map_or_else(|| "-".to_owned(), |value| value.to_string())
    }

    writeln!(out, "\nTool output token estimates")?;
    writeln!(out, "Measured calls only; '-' means unavailable.")?;
    writeln!(
        out,
        "{:<10} {:<6} {:>8} {:>10} {:>12} {:>12} {:>12} {:>8}",
        "Day (UTC)", "Mode", "Measured", "Unmeasured", "Input", "Output", "Saved", "Saved %"
    )?;
    for row in report.filters.iter().chain([&report.total]) {
        let tokens = &row.tokens;
        writeln!(
            out,
            "{:<10} {:<6} {:>8} {:>10} {:>12} {:>12} {:>12} {:>8}",
            row.day.as_deref().unwrap_or("-"),
            row.mode,
            tokens.measured_calls,
            tokens.unmeasured_calls,
            show(tokens.input_tokens),
            show(tokens.output_tokens),
            show(tokens.saved_tokens),
            tokens
                .savings_percent
                .map_or_else(|| "-".to_owned(), |value| format!("{value:.2}%"))
        )?;
    }

    writeln!(out, "\nTool output tokenizers (measured calls)")?;
    if report.measurements.is_empty() {
        writeln!(out, "None recorded")?;
    } else {
        writeln!(
            out,
            "{:<10} {:<6} {:<20} {:<20} {:>8}",
            "Day (UTC)", "Mode", "Tokenizer", "Version", "Measured"
        )?;
        for row in &report.measurements {
            writeln!(
                out,
                "{:<10} {:<6} {:<20} {:<20} {:>8}",
                row.day.as_deref().unwrap_or("-"),
                row.mode,
                row.tokenizer,
                row.tokenizer_version,
                row.tokens.measured_calls
            )?;
        }
    }
    if let Some(scopes) = &report.scopes {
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
                row.project_id.as_deref().unwrap_or("-"),
                total.calls,
                total.bytes.input_bytes,
                total.bytes.output_bytes,
                total.saved_bytes,
                total.savings_percent
            )?;
        }
    }
    if !report.usage.is_empty() {
        writeln!(out, "\nReported tokens")?;
    }
    for row in &report.usage {
        let tokens = &row.tokens;
        writeln!(
            out,
            "{} {} {}  responses={} input={} cached={} uncached={} output={}",
            row.day.as_deref().unwrap_or("-"),
            row.provider.as_deref().unwrap_or("-"),
            row.model.as_deref().unwrap_or("-"),
            tokens.responses,
            show(tokens.input_tokens),
            show(tokens.cached_tokens),
            show(tokens.uncached_tokens),
            show(tokens.output_tokens)
        )?;
    }
    Ok(())
}
