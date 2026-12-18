fn group_size(line: &str) -> Option<usize> {
    let size = line.strip_prefix("running ")?;
    size.strip_suffix(" tests")
        .or_else(|| size.strip_suffix(" test"))?
        .parse()
        .ok()
}

fn totals(line: &str) -> Option<[usize; 3]> {
    let (state, fields) = line.strip_prefix("test result: ")?.split_once(". ")?;
    let mut fields = fields.split("; ");
    let mut count = |suffix| fields.next()?.strip_suffix(suffix)?.parse::<usize>().ok();
    let result = [count(" passed")?, count(" failed")?, count(" ignored")?];
    if count(" measured")? != 0 || state != if result[1] == 0 { "ok" } else { "FAILED" } {
        return None;
    }
    count(" filtered out")?;
    let duration = fields
        .next()?
        .strip_prefix("finished in ")?
        .strip_suffix('s')?;
    if duration.parse::<f64>().ok()?.is_finite() && fields.next().is_none() {
        Some(result)
    } else {
        None
    }
}

// Plain paths, or doctests like `src/lib.rs - foo (line 3)`. Direct stdout
// before a name ("warning: ... test x") makes the row ambiguous.
fn plausible_name(name: &str) -> bool {
    let plain = |s: &str| !s.is_empty() && !s.contains(char::is_whitespace);
    !name.contains(": ")
        && !name.contains(" test ")
        && (plain(name)
            || name
                .split_once(" - ")
                .is_some_and(|(file, item)| plain(file) && item.contains(" (line ")))
}

pub(super) fn tests(text: &str) -> Option<(String, usize)> {
    let mut lines = text.split_inclusive('\n');
    let mut output = String::new();
    let mut omitted = 0;
    while let Some(line) = lines.next() {
        output.push_str(line);
        let Some(size) = group_size(line.trim_end()) else {
            if line.starts_with("running ")
                || line.starts_with("test result:")
                || (line.starts_with("test ") && line.contains(" ... "))
            {
                return None;
            }
            continue;
        };
        // Only the declared result rows are eligible. A panic may print a
        // convincing "test ... ok" line in the failure detail that follows.
        let mut seen = [0; 3];
        let mut failed = Vec::new();
        for _ in 0..size {
            let row = lines.next()?;
            let (name, status) = row.trim_end().strip_prefix("test ")?.split_once(" ... ")?;
            // A test may write directly to stdout between its name and status.
            if !plausible_name(name) || status.contains(" ... ") {
                return None;
            }
            match status {
                "ok" => {
                    seen[0] += 1;
                    continue;
                }
                "FAILED" => {
                    seen[1] += 1;
                    failed.push(name);
                }
                s if s == "ignored" || s.starts_with("ignored, ") => seen[2] += 1,
                _ => return None,
            }
            output.push_str(row);
        }
        let mut in_details = false;
        let mut last_header = None;
        loop {
            let detail = lines.next()?;
            if detail.starts_with("running ") {
                return None;
            }
            if detail.starts_with("test result:") {
                if totals(detail.trim_end())? != seen {
                    return None;
                }
                // Only collapse a second header introducing the actual list.
                // Lookalike lines in captured panic output are diagnostics.
                // libtest sorts that list; rows arrive in completion order.
                failed.sort_unstable();
                if let Some((start, end)) = last_header
                    && {
                        let mut listed: Vec<_> =
                            output[end..].trim_end().lines().map(str::trim).collect();
                        listed.sort_unstable();
                        listed == failed
                    }
                {
                    output.replace_range(start..end, "");
                    omitted += 1;
                }
                output.push_str(detail);
                break;
            }
            if detail.trim_end() == "failures:" && !failed.is_empty() {
                if in_details {
                    last_header = Some((output.len(), output.len() + detail.len()));
                }
                in_details = true;
            } else if !in_details && !detail.trim().is_empty() {
                return None;
            }
            output.push_str(detail);
        }
        omitted += seen[0];
    }
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::tests;
    const MIXED: &str = "running 3 tests\ntest a ... ok\ntest b ... ignored, slow\ntest c ... FAILED\n\
        failures:\ntest keep ... ok\ntest result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.1s\n";

    #[test]
    fn preserves_ignored_and_failing_test_output() {
        let (short, count) = tests(&MIXED.repeat(2)).unwrap();
        assert_eq!(count, 2);
        assert_eq!(short, MIXED.replace("test a ... ok\n", "").repeat(2));
    }

    #[test]
    fn only_removes_a_repeated_header_before_the_failure_list() {
        let panic = "failures:\ntest extra ... FAILED\nfailures:\n    c\n";
        let input = MIXED.replace("test keep ... ok\n", panic);
        let (short, count) = tests(&input).unwrap();
        assert_eq!(count, 2);
        assert!(short.contains("failures:\nfailures:\ntest extra ... FAILED\n    c\n"));
    }

    #[test]
    fn accepts_doctests_and_unsorted_failures() {
        let doc = MIXED.replace("test a ...", "test src/lib.rs - foo (line 3) ...");
        assert_eq!(tests(&doc).unwrap().1, 1);
        let two = "running 3 tests\ntest a ... ok\ntest z ... FAILED\ntest b ... FAILED\n\
            failures:\n\n---- z ----\npanic\n\nfailures:\n    b\n    z\n\n\
            test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s\n";
        let (short, count) = tests(two).unwrap();
        assert_eq!(count, 2);
        assert_eq!(short.matches("failures:").count(), 1);
    }

    #[test]
    fn rejects_inconsistent_groups_and_incomplete_tails() {
        for input in [
            MIXED.replace("1 passed", "11 passed"),
            MIXED.replace("FAILED. 1", "ok. 1"),
            MIXED.replace("ignored, slow", "unknown"),
            MIXED.replace("0.1s", "0."),
            format!("{MIXED}running 1 test\ntest x ... ok\n"),
            format!("{MIXED}test extra ... FAILED\n"),
            MIXED.replace("test a ...", "test warning: cache unavailable. test a ..."),
        ] {
            assert!(tests(&input).is_none());
        }
    }
}
