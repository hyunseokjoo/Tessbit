//! Recognize a complete verbose pytest run. Do not classify traceback lines as results.
//! Passing rows, the session header (platform, rootdir, ...), progress
//! columns and the warnings docs link are dropped; the original is kept.
fn heading(line: &str, title: &str) -> bool {
    line.starts_with("===") && line.ends_with("===") && line.trim_matches('=').trim() == title
}

/// `(name, status, row without its progress column)`.
fn row(line: &str) -> Option<(&str, &str, &str)> {
    let line = if let Some((row, percent)) = line.rsplit_once(" [") {
        let progress = percent
            .trim_start()
            .strip_suffix("%]")?
            .parse::<u8>()
            .ok()?;
        if progress > 100 {
            return None;
        }
        row.trim_end()
    } else {
        line
    };
    // Names have no whitespace. Only SKIPPED and XFAIL may carry a `(reason)`.
    let (name, rest) = line.split_once(' ')?;
    let (status, reason) = rest.split_once(' ').unwrap_or((rest, ""));
    let (file, test) = name.split_once("::")?;
    if !file.ends_with(".py")
        || test.is_empty()
        || !(reason.is_empty()
            || matches!(status, "SKIPPED" | "XFAIL")
                && reason.starts_with('(')
                && reason.ends_with(')'))
    {
        return None;
    }
    Some((name, status, line))
}

fn totals(line: &str) -> Option<(&str, [usize; 4])> {
    let clean = line.trim_matches('=').trim();
    let (counts, elapsed) = clean.rsplit_once(" in ")?;
    if !elapsed.strip_suffix('s')?.parse::<f64>().ok()?.is_finite() {
        return None;
    }
    let mut counts_by_status = [None; 4];
    let mut warnings = None;
    for field in counts.split(", ") {
        let (number, label) = field.split_once(' ')?;
        let target = match label {
            "passed" => &mut counts_by_status[0],
            "failed" => &mut counts_by_status[1],
            "skipped" => &mut counts_by_status[2],
            "xfailed" => &mut counts_by_status[3],
            "warning" | "warnings" => &mut warnings,
            _ => return None,
        };
        if target.replace(number.parse::<usize>().ok()?).is_some() {
            return None;
        }
    }
    Some((counts, counts_by_status.map(Option::unwrap_or_default)))
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    let mut lines = text.lines();
    if !heading(lines.next()?, "test session starts") {
        return None;
    }
    let (summary, totals) = totals(lines.next_back()?)?;
    let [passed, failed, _, _] = totals;
    let mut output = String::new();
    let size = loop {
        let line = lines.next()?;
        // `pytest -v` prints the collecting prefix even into a pipe.
        if let Some(collected) = line
            .strip_prefix("collecting ... ")
            .unwrap_or(line)
            .strip_prefix("collected ")
        {
            let (size, unit) = collected.split_once(' ')?;
            if !matches!(unit, "item" | "items") {
                return None;
            }
            break size.parse::<usize>().ok()?;
        }
        if !(line.starts_with("platform ")
            || line.starts_with("rootdir: ")
            || line.starts_with("cachedir: ")
            || line.starts_with("plugins: ")
            || line.starts_with("configfile: "))
        {
            return None;
        }
    };
    if passed == 0
        || totals
            .iter()
            .copied()
            .try_fold(0usize, usize::checked_add)?
            != size
    {
        return None;
    }
    let mut failures = std::collections::HashSet::new();
    let mut rows = 0;
    let mut observed = [0; 4];
    while rows < size {
        let line = lines.next()?;
        if line.is_empty() {
            continue;
        }
        let (name, status, shown) = row(line)?;
        let index = match status {
            "PASSED" => 0,
            "FAILED" if failures.insert(name) => 1,
            "SKIPPED" => 2,
            "XFAIL" => 3,
            _ => return None,
        };
        observed[index] += 1;
        if index != 0 {
            output.push_str(shown);
            output.push('\n');
        }
        rows += 1;
    }
    if observed != totals {
        return None;
    }

    let mut in_summary = false;
    let mut has_details = false;
    let mut errors = std::collections::HashSet::new();
    for line in lines {
        if heading(line, "test session starts")
            || line
                .strip_prefix("collecting ... ")
                .unwrap_or(line)
                .starts_with("collected ")
        {
            return None;
        }
        if line.is_empty() || line.starts_with("-- Docs: https://docs.pytest.org/") {
            continue;
        }
        if !has_details && !in_summary && row(line).is_some() {
            return None;
        }
        if heading(line, "FAILURES") {
            has_details = true;
            continue;
        }
        if heading(line, "short test summary info") {
            in_summary = true;
            continue;
        }
        if has_details
            && !in_summary
            && let Some(msg) = line.strip_prefix("E ")
        {
            errors.insert(msg.trim_start());
        }
        if in_summary
            && failed == 1
            && let Some((name, message)) = line
                .strip_prefix("FAILED ")
                .and_then(|s| s.split_once(" - "))
            && failures.contains(name)
            && errors.contains(message)
        {
            continue;
        }
        output.push_str(line);
        output.push('\n');
    }
    if failed > 0 && errors.is_empty() {
        return None;
    }
    output.push_str(summary);
    output.push('\n');
    let omitted = text.lines().count().checked_sub(output.lines().count())?;
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;
    const OK: &str = "===== test session starts =====\ncollected 1 item\n\na.py::test_one PASSED [100%]\n===== 1 passed in 0.01s =====\n";

    #[test]
    fn success_checks_row_counts_and_percentages() {
        assert_eq!(summarize(OK), Some(("1 passed\n".into(), 4)));
        let collecting = OK.replace("collected", "collecting ... collected");
        assert_eq!(summarize(&collecting), Some(("1 passed\n".into(), 4)));
        for broken in [
            OK.replace("100%", "101%"),
            OK.replace("1 passed", "11 passed"),
            OK.replace("1 item", "2 items"),
            OK.replace("PASSED", "SKIPPED"),
            OK.replace("test session starts", "other session"),
            OK.replace("0.01s", "0."),
            OK.replace(" PASSED", " warning: direct stdout PASSED"),
            OK.replace("===== 1 passed", "a.py::test_extra FAILED\n===== 1 passed"),
            OK.replace("collected", "unknown plugin output\ncollected"),
            OK.replace("PASSED", "PASSED (reason)"),
            OK.replace("PASSED", "SKIPPED (no paren"),
        ] {
            assert!(summarize(&broken).is_none());
        }
    }

    #[test]
    fn skipped_and_expected_failures_stay_visible() {
        let raw = "==== test session starts ====\ncollected 3 items\na.py::test_x PASSED\na.py::test_y SKIPPED\na.py::test_z XFAIL\n==== 1 passed, 1 skipped, 1 xfailed in 0.01s ====\n";
        let (out, _) = summarize(raw).unwrap();
        assert!(out.starts_with("a.py::test_y SKIPPED\na.py::test_z XFAIL\n"));
        assert!(summarize(&raw.replace("XFAIL", "SKIPPED")).is_none());
    }

    #[test]
    fn preserves_diagnostics_including_success_lookalikes() {
        let input = "==== test session starts ====\ncollected 2 items\na.py::test_x PASSED\na.py::test_y FAILED\n==== FAILURES ====\nE   AssertionError: x\na.py::test_z PASSED\nwarning: old\n==== short test summary info ====\nFAILED a.py::test_y - other\n==== 1 failed, 1 passed, 1 warning in 0.02s ====\n";
        let (short, _) = summarize(input).unwrap();
        assert!(short.contains("a.py::test_z PASSED\nwarning: old\nFAILED a.py::test_y - other"));
        assert!(short.ends_with("1 failed, 1 passed, 1 warning\n"));
    }
}
