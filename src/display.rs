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
    if !report.usage.is_empty() {
        writeln!(out, "\nReported tokens")?;
    }
    for row in &report.usage {
        let tokens = &row.tokens;
        let show = |n: Option<u128>| n.map_or_else(|| "-".to_owned(), |v| v.to_string());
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
