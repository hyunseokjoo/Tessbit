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

pub(super) fn tests(text: &str) -> Option<(String, usize)> {
    let mut lines = text.split_inclusive('\n');
    let mut output = String::new();
    let mut omitted = 0;
    while let Some(line) = lines.next() {
        output.push_str(line);
        let Some(size) = group_size(line.trim_end()) else {
            if line.starts_with("running ") || line.starts_with("test result:") {
                return None;
            }
            continue;
        };
        // Only the declared result rows are eligible. A panic may print a
        // convincing "test ... ok" line in the failure detail that follows.
        let mut seen = [0; 3];
        for _ in 0..size {
            let row = lines.next()?;
            let (name, status) = row.trim_end().strip_prefix("test ")?.rsplit_once(" ... ")?;
            if name.is_empty() {
                return None;
            }
            match status {
                "ok" => {
                    seen[0] += 1;
                    continue;
                }
                "FAILED" => seen[1] += 1,
                s if s == "ignored" || s.starts_with("ignored, ") => seen[2] += 1,
                _ => return None,
            }
            output.push_str(row);
        }
        loop {
            let detail = lines.next()?;
            output.push_str(detail);
            if detail.starts_with("running ") {
                return None;
            }
            if detail.starts_with("test result:") {
                if totals(detail.trim_end())? != seen {
                    return None;
                }
                break;
            }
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
    fn rejects_inconsistent_groups_and_incomplete_tails() {
        for input in [
            MIXED.replace("1 passed", "11 passed"),
            MIXED.replace("FAILED. 1", "ok. 1"),
            MIXED.replace("ignored, slow", "unknown"),
            MIXED.replace("0.1s", "0."),
            format!("{MIXED}running 1 test\ntest x ... ok\n"),
        ] {
            assert!(tests(&input).is_none());
        }
    }
}
