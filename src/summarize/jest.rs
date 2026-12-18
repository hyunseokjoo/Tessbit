//! One complete, non-watch Jest run. Bare `PASS path` rows go once the
//! `Test Suites:` total confirms them, and the closing "Summary of all failing
//! tests" goes when every failure in it was already printed above.

const SUMMARY: &str = "Summary of all failing tests";

/// `PASS path` or `PASS path (5.2 s)`; `None` for anything else.
fn pass_row(line: &str) -> Option<()> {
    let rest = line.trim_end().strip_prefix("PASS ")?;
    let path = match rest.split_once(" (") {
        Some((path, time)) => {
            time.strip_suffix(" s)")?.parse::<f64>().ok()?;
            path
        }
        None => rest,
    };
    (!path.is_empty() && !path.contains(char::is_whitespace)).then_some(())
}

/// `Test Suites: 1 failed, 26 passed, 27 total` gives 26 when the parts add up.
fn passed(line: &str, label: &str) -> Option<usize> {
    let fields = line.strip_prefix(label)?.trim_start();
    let (fields, total) = fields.rsplit_once(", ").unwrap_or(("", fields));
    let total = total.strip_suffix(" total")?.parse::<usize>().ok()?;
    let (mut sum, mut passed) = (0usize, 0);
    for field in fields.split(", ").filter(|field| !field.is_empty()) {
        let (count, name) = field.split_once(' ')?;
        let count = count.parse::<usize>().ok()?;
        match name {
            "passed" => passed = count,
            "failed" | "skipped" | "todo" => {}
            _ => return None,
        }
        sum = sum.checked_add(count)?;
    }
    (sum == total).then_some(passed)
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    if text.contains("Watch Usage") || text.contains("Press w to show more") {
        return None;
    }
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut totals = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("Test Suites: "));
    let (end, suites) = totals.next()?;
    if totals.next().is_some() {
        return None;
    }
    let passed_suites = passed(suites.trim_end(), "Test Suites:")?;
    passed(lines.get(end + 1)?.trim_end(), "Tests:")?;

    let summary = lines[..end]
        .iter()
        .position(|line| line.trim_end() == SUMMARY);
    let report_end = summary.unwrap_or(end);
    let mut output = String::with_capacity(text.len());
    let (mut folded, mut rows) = (0, 0);
    for (index, line) in lines[..report_end].iter().enumerate() {
        if pass_row(line).is_some() {
            rows += 1;
            // A row followed by indented output, like `● Console`, introduces it.
            if !lines[index + 1].starts_with(' ') {
                folded += 1;
                continue;
            }
        }
        output.push_str(line);
    }
    // Jest 30 prints no PASS rows when stderr is not a terminal.
    if rows != passed_suites && rows != 0 {
        return None;
    }
    let mut omitted = folded;
    if let Some(start) = summary {
        let blocks = format!("\n{}", lines[start + 1..end].concat().trim_end());
        // Every block must already appear above, word for word.
        let shown = blocks.starts_with("\nFAIL ")
            && blocks
                .split("\nFAIL ")
                .skip(1)
                .all(|block| output.contains(&format!("FAIL {block}\n")));
        if shown {
            omitted += end - start;
        } else {
            lines[start..end]
                .iter()
                .for_each(|line| output.push_str(line));
        }
    }
    lines[end..].iter().for_each(|line| output.push_str(line));
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    const FAILURE: &str = "FAIL src/panel.test.js\n  ● panel › rejects missing key\n\n\
        \x20   Expected: 401\n    Received: 403\n\n      at Object.toBe (src/panel.test.js:4:22)\n\n";
    const ROWS: &str = "PASS src/a.test.js\nPASS src/b.test.js (5.2 s)\n";
    const CONSOLE: &str =
        "PASS src/c.test.js\n  ● Console\n\n    console.warn\n      deprecated\n\n";

    fn run(rows: &str, summary: &str, suites: &str) -> String {
        format!(
            "{rows}{FAILURE}{summary}Test Suites: {suites}\nTests:       1 failed, 1 todo, 6 passed, 8 total\n\
             Snapshots:   0 total\nTime:        0.9 s\nRan all test suites.\n"
        )
    }

    #[test]
    fn folds_bare_pass_rows_and_the_repeated_failure_summary() {
        let summary = format!("\nSummary of all failing tests\n{FAILURE}\n");
        let input = run(
            &format!("{ROWS}{CONSOLE}"),
            &summary,
            "1 failed, 3 passed, 4 total",
        );
        let (output, omitted) = summarize(&input).unwrap();
        assert_eq!(output, input.replace(ROWS, "").replace(&summary[1..], ""));
        assert_eq!(omitted, 2 + summary.lines().count() - 1);
        // Jest 30 prints no rows; the totals alone are enough.
        let input = run("", "", "1 failed, 3 passed, 4 total");
        assert_eq!(summarize(&input), Some((input, 0)));
    }

    #[test]
    fn uncertain_runs_pass_through() {
        let good = run(ROWS, "", "1 failed, 2 passed, 3 total");
        let fake = "Summary of all failing tests\nFAIL src/other.test.js\n  ● x\n\n";
        for input in [
            run(ROWS, "", "1 failed, 3 passed, 4 total"),
            run(ROWS, "", "1 failed, 2 passed, 4 total"),
            run(ROWS, "", "1 failed, 2 passed, 1 weird, 4 total"),
            good.replace("Tests:       1 failed", "Tests:       2 failed"),
            good.replace(FAILURE, &format!("{FAILURE}PASS src/fake.test.js\n")),
            format!("{good}\nWatch Usage\n › Press a to run all tests.\n"),
            format!("{good}{good}"),
            good[..good.find("Test Suites").unwrap()].to_owned(),
        ] {
            assert!(summarize(&input).is_none(), "{input}");
        }
        // A summary with a failure not shown above stays.
        let input = run(ROWS, fake, "1 failed, 2 passed, 3 total");
        assert!(summarize(&input).unwrap().0.contains(fake));
    }
}
