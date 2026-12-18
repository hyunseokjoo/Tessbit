//! `cargo build`, `check` and `clippy`: drop package progress rows, keep the rest.

// Cargo right-aligns status verbs to 12 columns. Anything off that grid is not
// a status row.
fn progress(line: &str) -> bool {
    let rest = line.trim_start_matches(' ');
    let Some((verb, rest)) = rest.split_once(' ') else {
        return false;
    };
    if line.len() - rest.len() != 13 {
        return false;
    }
    match verb {
        "Downloading" => rest == "crates ...",
        "Updating" => rest == "crates.io index",
        "Blocking" => rest.starts_with("waiting for file lock on "),
        "Locking" => rest
            .split_once(" package")
            .is_some_and(|(count, _)| count.parse::<u32>().is_ok()),
        "Compiling" | "Checking" | "Downloaded" | "Fresh" | "Adding" => package(rest),
        _ => false,
    }
}

// `name v1.2.3` with an optional ` (source)`.
fn package(text: &str) -> bool {
    let id = match text.split_once(" (") {
        Some((id, source)) if source.ends_with(')') => id,
        Some(_) => return false,
        None => text,
    };
    id.split_once(" v").is_some_and(|(name, version)| {
        !name.is_empty()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            && version.starts_with(|c: char| c.is_ascii_digit())
            && version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c))
    })
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    // A final result proves the run is complete. Cut-off builds and
    // `cargo run` program output pass through.
    let last = text.lines().rev().find(|line| !line.trim().is_empty())?;
    if !last.starts_with("    Finished ") && !last.starts_with("error: could not compile ") {
        return None;
    }
    let mut output = String::with_capacity(text.len());
    let mut omitted = 0;
    // Rows inside a rustc diagnostic, up to its blank line, are kept verbatim.
    let mut diagnostic = false;
    let mut after_header = false;
    // Build script output after `Caused by:` is arbitrary text.
    let mut opaque = false;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        opaque |= bare == "Caused by:";
        if !opaque && progress(bare) && (!diagnostic || after_header) {
            // A header directly followed by a row was a one-line warning,
            // like `warning: `dep` (lib) generated 2 warnings`.
            diagnostic = false;
            after_header = false;
            omitted += 1;
            continue;
        }
        after_header = bare.starts_with("warning") || bare.starts_with("error");
        diagnostic = after_header || (diagnostic && !bare.is_empty());
        output.push_str(line);
    }
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    const WARNING: &str = "warning: unused variable: `x`\n --> src/main.rs:5:9\n  |\n\
        5 |     let x = 3;\n  |         ^ help: prefix it with an underscore: `_x`\n\n";

    #[test]
    fn drops_only_status_rows() {
        let rows = "     Locking 2 packages to latest compatible versions\n      Adding sha2 v0.10.9 (available: v0.11.1)\n    Updating crates.io index\n   Compiling serde v1.0.230\n    Checking demo v0.1.0 (/tmp/demo)\n  \
            Downloaded itoa v1.0.19\n Downloading crates ...\n    Blocking waiting for file lock on package cache\n";
        let kept = "    Updating git repository `https://example.org/x`\n";
        let tail = "warning: `demo` (bin \"demo\") generated 1 warning\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.81s\n";
        let input = format!("{kept}{rows}{WARNING}{tail}");
        assert_eq!(
            summarize(&input),
            Some((format!("{kept}{WARNING}{tail}"), 8))
        );
        let crlf = input.replace('\n', "\r\n");
        assert_eq!(summarize(&crlf).unwrap().1, 8);
    }

    #[test]
    fn keeps_rows_inside_diagnostics_and_build_script_output() {
        let fake = "   Compiling fake v1.0.0\n";
        let failure = "error: could not compile `demo` (bin \"demo\") due to 1 previous error\n";
        let note = format!("error: linking failed\n  = note: ld output:\n{fake}\n");
        let script = format!(
            "error: failed to run custom build command for `x v0.1.0`\n\nCaused by:\n  --- stdout\n\n{fake}"
        );
        for (body, omitted) in [(note, 2), (script, 1)] {
            let input = format!("{fake}{body}{fake}{failure}");
            let (short, count) = summarize(&input).unwrap();
            assert_eq!(count, omitted);
            assert!(short.starts_with(&body));
        }
        // A one-line warning has no body; the row after it is progress.
        let input = format!("warning: `dep` (lib) generated 1 warning\n{fake}{failure}");
        assert_eq!(summarize(&input).unwrap().1, 1);
    }

    #[test]
    fn passes_unfinished_or_misaligned_output() {
        for input in [
            "   Compiling a v1.0.0\n",
            "   Compiling a v1.0.0\n     Running `target/debug/a`\nhello\n",
        ] {
            assert_eq!(summarize(input), None);
        }
        for row in [
            "  Compiling a v1.0.0",
            "   Compiling a 1.0.0",
            "   Compiling a v1.0.0 (src",
            "   Compiling a b v1.0.0",
            "    Checking warning: v1",
        ] {
            let input = format!("{row}\n    Finished `dev` profile in 1s\n");
            assert_eq!(summarize(&input).unwrap().1, 0, "{row}");
        }
    }
}
