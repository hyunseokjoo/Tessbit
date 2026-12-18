//! Generic log summary. An exact repeat prints once with `×N`. A run of lines
//! that differ only in digits (timestamps, counters) keeps its first and last
//! line around one `… N similar` line. Diagnostic lines never merge on digits,
//! so every distinct error, warning, location and stack frame stays.

const DIAGNOSTIC: [&str; 7] = [
    "error",
    "warn",
    "fatal",
    "panic",
    "exception",
    "traceback",
    "fail",
];

fn diagnostic(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.starts_with(char::is_whitespace) || DIAGNOSTIC.iter().any(|word| lower.contains(word))
}

/// The line with every digit run replaced by `#`.
fn template(line: &str) -> String {
    let mut key = String::with_capacity(line.len());
    let mut in_number = false;
    for c in line.chars() {
        if c.is_ascii_digit() {
            if !in_number {
                key.push('#');
            }
            in_number = true;
        } else {
            key.push(c);
            in_number = false;
        }
    }
    key
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut output = String::new();
    let mut omitted = 0;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let run = |same: &dyn Fn(&str) -> bool| {
            i + 1 + lines[i + 1..].iter().take_while(|next| same(next)).count()
        };
        let end = run(&|next| next == line);
        if end - i >= 2 {
            output.push_str(line.trim_end_matches(['\n', '\r']));
            output.push_str(&format!(" ×{}\n", end - i));
            omitted += end - i - 1;
            i = end;
            continue;
        }
        if !diagnostic(line) {
            let key = template(line);
            let end = run(&|next| !diagnostic(next) && template(next) == key);
            if end - i >= 3 {
                output.push_str(line);
                output.push_str(&format!("… {} similar\n", end - i - 2));
                output.push_str(lines[end - 1]);
                omitted += end - i - 2;
                i = end;
                continue;
            }
        }
        output.push_str(line);
        i += 1;
    }
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    #[test]
    fn repeats_and_timestamp_runs_fold() {
        let timed: String = (0..45)
            .map(|s| format!("2026-01-01T00:00:{s:02}Z INFO waiting for worker 14\n"))
            .collect();
        let (out, omitted) = summarize(&format!("{timed}ERROR E_TIMEOUT\n")).unwrap();
        assert_eq!(
            out,
            "2026-01-01T00:00:00Z INFO waiting for worker 14\n… 43 similar\n\
             2026-01-01T00:00:44Z INFO waiting for worker 14\nERROR E_TIMEOUT\n"
        );
        assert_eq!(omitted, 43);
        let repeated = format!("{}WARN 3 warnings\n", "INFO idle\n".repeat(50));
        let (out, omitted) = summarize(&repeated).unwrap();
        assert_eq!(out, "INFO idle ×50\nWARN 3 warnings\n");
        assert_eq!(omitted, 49);
    }

    #[test]
    fn diagnostics_and_short_runs_stay() {
        let errors: String = [19, 27, 31]
            .map(|n| format!("ERROR E_IO at src/io.rs:{n}\n"))
            .concat();
        let stack =
            "thread 'main' panicked at src/a.rs:1:1\n  at frame 1\n  at frame 2\n  at frame 3\n";
        let pair = "INFO step 1\nINFO step 2\n";
        for input in [errors.as_str(), stack, pair] {
            assert_eq!(summarize(input), Some((input.to_owned(), 0)));
        }
        let (out, _) = summarize(&format!("{errors}{errors}")).unwrap();
        assert_eq!(out.matches("ERROR").count(), 6);
    }
}
