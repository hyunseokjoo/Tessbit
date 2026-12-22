use super::{Report, TOP_TOOLS, longctx, prefix};
use std::io::{self, Write};

pub(super) fn render(out: &mut impl Write, report: &Report) -> io::Result<()> {
    for p in &report.providers {
        writeln!(
            out,
            "{}: {} files, {} API calls, {} input tokens, last {} days",
            p.provider, p.files, p.calls, p.input_tokens, report.days
        )?;
        writeln!(
            out,
            "Skipped: {} unparsed lines, {} tool results the tokenizer could not count, {} calls without a timestamp",
            p.skipped.unparsed_lines, p.skipped.uncounted_results, p.skipped.undated_calls
        )?;
        writeln!(
            out,
            "\nCost share\n{:<24} {:>15} {:>7} {:>8}",
            "Kind", "Tokens", "Weight", "Cost %"
        )?;
        for c in &p.cost {
            writeln!(
                out,
                "{:<24} {:>15} {:>7} {:>7.1}%",
                c.kind, c.tokens, c.weight, c.percent
            )?;
        }
        writeln!(
            out,
            "\nInput composition\n{:<24} {:>15} {:>8}",
            "Part", "Tokens", "Input %"
        )?;
        for s in &p.input_composition {
            writeln!(out, "{:<24} {:>15} {:>7.1}%", s.name, s.tokens, s.percent)?;
        }
        writeln!(
            out,
            "\nTool result lifetime (top {TOP_TOOLS})\n{:<24} {:>8} {:>12} {:>15} {:>8}",
            "Tool", "Results", "Tokens", "Lifetime", "Input %"
        )?;
        for t in &p.tool_results {
            writeln!(
                out,
                "{:<24} {:>8} {:>12} {:>15} {:>7.1}%",
                t.name, t.results, t.tokens, t.lifetime_tokens, t.percent
            )?;
        }
        writeln!(
            out,
            "\nContext per call\nmedian {}  p90 {}\n{:<24} {:>8} {:>15}",
            p.context.median, p.context.p90, "Over", "Calls %", "Beyond, input %"
        )?;
        for o in &p.context.over {
            writeln!(
                out,
                "{:<24} {:>7.1}% {:>14.1}%",
                o.threshold, o.calls_percent, o.tokens_beyond_percent
            )?;
        }
        writeln!(
            out,
            "\nCache writes\n{:<24} {:>15} {:>8}",
            "Reason", "Tokens", "Writes %"
        )?;
        for s in &p.cache_writes {
            writeln!(out, "{:<24} {:>15} {:>7.1}%", s.name, s.tokens, s.percent)?;
        }
        prefix::render(out, &p.prefix_composition)?;
        longctx::render(out, &p.long_context)?;
        writeln!(out)?;
    }
    Ok(())
}
