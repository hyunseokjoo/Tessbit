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
pub(super) fn template(line: &str) -> String {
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

fn numbers(line: &str) -> Vec<&str> {
    line.split(|c: char| !c.is_ascii_digit())
        .filter(|n| !n.is_empty())
        .collect()
}

/// Lines holding an outlier in a mostly-constant number position, such as a
/// 500 among 200s or exit code 1 among 0s. Positions that only increase
/// (timestamps, counters) or take many values (IDs) vary freely, except for a
/// spike over 10x the median.
fn outliers(run: &[&str]) -> Vec<bool> {
    let columns: Vec<_> = run.iter().map(|line| numbers(line)).collect();
    let mut out = vec![false; run.len()];
    for p in 0..columns[0].len() {
        let column: Vec<_> = columns.iter().map(|numbers| numbers[p]).collect();
        let parsed: Option<Vec<u128>> = column.iter().map(|n| n.parse().ok()).collect();
        if parsed.as_ref().is_some_and(|v| v.is_sorted()) {
            continue;
        }
        // A spike over 10x the median (a 9000 ms request among 20s) stays.
        if let Some(values) = parsed {
            let mut sorted = values.clone();
            sorted.sort_unstable();
            let median = sorted[sorted.len() / 2];
            for (flag, value) in out.iter_mut().zip(values) {
                *flag |= median > 0 && value / 10 > median;
            }
        }
        let mut counts = std::collections::HashMap::new();
        for value in &column {
            *counts.entry(*value).or_insert(0usize) += 1;
        }
        let (mode, most) = counts
            .iter()
            .max_by_key(|(value, count)| (**count, std::cmp::Reverse(**value)))
            .map(|(value, count)| (*value, *count))
            .unwrap_or_default();
        if most * 2 > run.len() || counts.len() <= 3 {
            for (flag, value) in out.iter_mut().zip(&column) {
                *flag |= *value != mode;
            }
        }
    }
    out
}

/// A same-template run: outlier lines stay; each stretch of 3+ other lines
/// keeps its first and last line around `… N similar`. Outliers are judged on
/// `keys`, one per line with equal templates; logs pass the lines themselves.
pub(super) fn fold(run: &[&str], keys: &[&str], output: &mut String, omitted: &mut usize) {
    let outliers = outliers(keys);
    let mut start = 0;
    while start < run.len() {
        if outliers[start] {
            output.push_str(run[start]);
            start += 1;
            continue;
        }
        let end = start + outliers[start..].iter().take_while(|o| !**o).count();
        if end - start >= 3 {
            output.push_str(run[start]);
            output.push_str(&format!("… {} similar\n", end - start - 2));
            output.push_str(run[end - 1]);
            *omitted += end - start - 2;
        } else {
            run[start..end]
                .iter()
                .for_each(|line| output.push_str(line));
        }
        start = end;
    }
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
                fold(&lines[i..end], &lines[i..end], &mut output, &mut omitted);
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
    fn outliers_in_mostly_constant_numbers_stay_visible() {
        let access: String = (0..40)
            .map(|i| {
                let code = if i == 17 { 500 } else { 200 };
                format!("127.0.0.1 - - [19/Dec/2026:07:{i:02}:00 +0000] \"GET /api/items/{i} HTTP/1.1\" {code} 512\n")
            })
            .collect();
        let (out, omitted) = summarize(&access).unwrap();
        assert!(out.contains("/api/items/17 HTTP/1.1\" 500 512\n"), "{out}");
        assert_eq!(out.matches("similar").count(), 2);
        assert_eq!(omitted, 15 + 20);
        let exits: String = (0..30)
            .map(|i| format!("worker {i} exited with code {}\n", u8::from(i == 12)))
            .collect();
        let (out, _) = summarize(&exits).unwrap();
        assert!(out.contains("worker 12 exited with code 1\n"), "{out}");
        let latency: String = (0..30)
            .map(|i| format!("req {i} took {} ms\n", if i == 20 { 9000 } else { 10 + i }))
            .collect();
        assert!(
            summarize(&latency)
                .unwrap()
                .0
                .contains("req 20 took 9000 ms\n")
        );
        // Alternating categories never fold away the minority value.
        let mixed: String = (0..12)
            .map(|i| format!("GET /a/{i} {}\n", if i % 2 == 0 { 200 } else { 304 }))
            .collect();
        assert_eq!(summarize(&mixed).unwrap().0.matches(" 304").count(), 6);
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
