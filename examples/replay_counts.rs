//! Local benchmark helper. One JSON [text, mode] per line in, only counts out.
//! No Workspace, logging, CLI history, external tokenizer, or raw output.
use std::io::{self, BufRead, Write};
use tessbit::{Mode, count_tokens, filter};

fn counts(line: &str) -> Option<(u64, u64)> {
    let (text, name): (String, String) = serde_json::from_str(line).ok()?;
    let mode = match name.as_str() {
        "pass" => {
            let n = count_tokens(&text).ok()?;
            return Some((n, n));
        }
        "logs" => Mode::Logs,
        "json" => Mode::Json,
        _ => return None,
    };
    let measured = filter(mode, text.as_bytes(), io::sink())
        .ok()?
        .tokens
        .ok()?;
    Some((measured.input_tokens, measured.output_tokens))
}

fn main() -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        writeln!(stdout, "{}", serde_json::to_string(&counts(&line?))?)?;
        stdout.flush()?;
    }
    Ok(())
}
