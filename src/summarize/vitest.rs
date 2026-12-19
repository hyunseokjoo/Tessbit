//! Fold passing file rows from one complete, non-watch Vitest run. The final
//! `Test Files` count must confirm every folded row; otherwise pass through.

/// ` ✓ path (N tests) 4ms` gives `(N, true)`. A passing file that also has
/// skipped or todo tests gives `(N, false)`: it counts as passed but stays.
fn passing_file(line: &str) -> Option<(usize, bool)> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let (path, rest) = line.strip_prefix(" ✓ ")?.split_once(" (")?;
    let (counts, duration) = match rest.split_once(") ") {
        Some((counts, duration)) => (counts, Some(duration)),
        None => (rest.strip_suffix(')')?, None),
    };
    if path.is_empty() || path.contains(char::is_whitespace) {
        return None;
    }
    if let Some(duration) = duration {
        let number = duration
            .strip_suffix("ms")
            .or_else(|| duration.strip_suffix('s'))?;
        number.parse::<f64>().ok()?;
    }
    let mut segments = counts.split(" | ");
    let (tests, unit) = segments.next()?.split_once(' ')?;
    if !matches!(unit, "test" | "tests") {
        return None;
    }
    let mut plain = true;
    for segment in segments {
        let (count, label) = segment.split_once(' ')?;
        count.parse::<usize>().ok()?;
        if !matches!(label, "skipped" | "todo") {
            return None;
        }
        plain = false;
    }
    Some((tests.parse().ok()?, plain))
}

/// ` ❯ src/panel.test.ts:17:24` gives `"17"`.
fn location_row(line: &str) -> Option<&str> {
    let (rest, column) = line.trim_end().strip_prefix(" ❯ ")?.rsplit_once(':')?;
    let (path, row) = rest.rsplit_once(':')?;
    (!path.is_empty() && number(row) && number(column)).then_some(row)
}

/// `     17|   code` gives `"17"`; the caret row `       |    ^` gives `""`.
fn frame_row(line: &str) -> Option<&str> {
    let (row, code) = line.strip_prefix(' ')?.trim_start().split_once('|')?;
    if row.is_empty() {
        code.trim_end().trim_start().starts_with('^').then_some(row)
    } else {
        number(row).then_some(row)
    }
}

/// `⎯⎯⎯⎯[1/1]⎯` closes each failure.
fn closing_separator(line: &str) -> bool {
    let line = line.trim_end();
    line.starts_with('⎯')
        && line
            .trim_matches('⎯')
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(at, of)| number(at) && number(of))
}

fn number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit())
}

/// `   Start at  08:32:03`
fn start_time(line: &str) -> bool {
    line.trim_end()
        .strip_prefix("   Start at  ")
        .is_some_and(|time| {
            time.len() == 8 && time.bytes().all(|c| c.is_ascii_digit() || c == b':')
        })
}

/// `  Test Files  1 failed | 25 passed (26)` gives 25 when the parts add up.
fn passed(line: &str, label: &str) -> Option<usize> {
    let rest = line.trim().strip_prefix(label)?.strip_prefix("  ")?;
    let (fields, total) = rest.trim_start().rsplit_once(" (")?;
    let total = total.strip_suffix(')')?.parse::<usize>().ok()?;
    let (mut sum, mut passed) = (0usize, 0);
    for field in fields.split(" | ") {
        let (count, label) = field.split_once(' ')?;
        let count = count.parse::<usize>().ok()?;
        match label {
            "passed" => passed = count,
            "failed" | "skipped" | "todo" => {}
            _ => return None,
        }
        sum = sum.checked_add(count)?;
    }
    (sum == total).then_some(passed)
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    if [
        "Waiting for file changes",
        "press h to show help",
        " RERUN ",
    ]
    .iter()
    .any(|watch| text.contains(watch))
    {
        return None;
    }
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let first = lines.iter().find(|line| !line.trim().is_empty())?;
    if !first.starts_with(" RUN  v") || text.matches(" RUN  v").count() != 1 {
        return None;
    }
    let mut totals = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim_start().starts_with("Test Files "));
    let (summary, files_line) = totals.next()?;
    if totals.next().is_some() {
        return None;
    }
    let files_passed = passed(files_line, "Test Files")?;
    let tests_passed = passed(
        lines[summary + 1..]
            .iter()
            .find(|line| !line.trim().is_empty())?,
        "Tests",
    )?;

    // File rows come before the failure report; later lookalikes are output.
    let report = lines
        .iter()
        .position(|line| line.starts_with('⎯') || line.starts_with(" FAIL "))
        .unwrap_or(summary)
        .min(summary);
    let mut output = String::with_capacity(text.len());
    let (mut folded, mut kept, mut folded_tests, mut noise) = (0, 0, 0usize, 0);
    let mut skip = false;
    // The failing row number while inside a code frame.
    let mut frame = None;
    for (index, line) in lines.iter().enumerate() {
        if std::mem::take(&mut skip) {
            continue;
        }
        if index > summary {
            if start_time(line) || line.starts_with("   Duration  ") {
                noise += 1;
                continue;
            }
            // Vitest 4+ advice about worker isolation, always two lines.
            if line.starts_with("    Isolate  ")
                && lines
                    .get(index + 1)
                    .is_some_and(|next| next.starts_with("             at least "))
            {
                noise += 2;
                skip = true;
                continue;
            }
        }
        if index >= report && index < summary {
            if let Some(failing) = frame
                && let Some(row) = frame_row(line)
            {
                if row == failing {
                    output.push_str(line);
                } else {
                    noise += 1;
                }
                continue;
            }
            frame = location_row(line);
            if closing_separator(line) {
                noise += 1;
                continue;
            }
        }
        match passing_file(line) {
            Some(_) if index >= report => return None,
            Some((tests, true)) => {
                folded += 1;
                folded_tests = folded_tests.checked_add(tests)?;
                continue;
            }
            Some((_, false)) => kept += 1,
            None => {}
        }
        output.push_str(line);
    }
    // Vitest 4+ prints no passing file rows when stdout is not a terminal.
    if (folded + kept != files_passed && folded + kept != 0) || folded_tests > tests_passed {
        return None;
    }
    Some((output, folded + noise))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    fn run(rows: &str, files: &str, tests: &str) -> String {
        format!(
            " RUN  v3.0.0 /work\n\n{rows} ❯ src/b.test.ts (1 test | 1 failed) 8ms\n\n\
             ⎯⎯⎯ Failed Tests 1 ⎯⎯⎯\n\n FAIL  src/b.test.ts > b > fails\n\
             AssertionError: expected 1 to be 2\n ❯ src/b.test.ts:5:15\n\n\
             \x20Test Files  {files}\n      Tests  {tests}\n"
        )
    }

    const ROWS: &str = " ✓ src/a.test.ts (3 tests) 5ms\n ✓ src/c.test.ts (1 test) 1ms\n";

    #[test]
    fn folds_confirmed_passing_files_only() {
        let input = run(ROWS, "1 failed | 2 passed (3)", "1 failed | 4 passed (5)");
        let (output, folded) = summarize(&input).unwrap();
        assert_eq!(folded, 2);
        assert_eq!(output, input.replace(ROWS, ""));
        let skipped =
            " ✓ src/a.test.ts (3 tests) 5ms\n ✓ src/s.test.ts (2 tests | 1 skipped) 1ms\n";
        let input = run(
            skipped,
            "1 failed | 2 passed (3)",
            "1 failed | 4 passed | 1 skipped (6)",
        );
        let (output, folded) = summarize(&input).unwrap();
        assert_eq!(folded, 1);
        assert!(output.contains(" ✓ src/s.test.ts (2 tests | 1 skipped) 1ms\n"));
    }

    #[test]
    fn drops_timing_noise_after_the_totals_only() {
        let plain = run("", "1 failed | 2 passed (3)", "1 failed | 4 passed (5)");
        let noise = "   Start at  08:32:03\n   Duration  300ms\n\n    Isolate  3 workers spawned\n\
             \x20            at least ~1ms faster with isolate: false\n";
        let (output, omitted) = summarize(&format!("{plain}{noise}")).unwrap();
        assert_eq!(omitted, 4);
        assert_eq!(output, format!("{plain}\n"));
        // The same text in the failure report is test output.
        let input = plain.replace("AssertionError", "   Start at  08:32:03\nAssertionError");
        assert_eq!(summarize(&input), Some((input, 0)));
    }

    #[test]
    fn keeps_only_the_failing_row_of_a_code_frame() {
        let frame = " ❯ src/b.test.ts:5:15\n      4|   test(\"fails\", () => {\n      5|     expect(1).toBe(2);\n\
             \x20      |               ^\n      6|   });\n\n⎯⎯⎯⎯⎯⎯[1/1]⎯\n";
        let plain = run("", "1 failed | 2 passed (3)", "1 failed | 4 passed (5)");
        let input = plain.replace(" ❯ src/b.test.ts:5:15\n", frame);
        let (output, omitted) = summarize(&input).unwrap();
        assert_eq!(omitted, 4);
        assert_eq!(
            output,
            plain.replace(":5:15\n", ":5:15\n      5|     expect(1).toBe(2);\n\n")
        );
        // Numbered lines elsewhere are output, not a frame.
        let input = plain.replace("AssertionError", "      4| text\nAssertionError");
        assert_eq!(summarize(&input), Some((input, 0)));
    }

    #[test]
    fn uncertain_runs_pass_through() {
        let good = run(ROWS, "1 failed | 2 passed (3)", "1 failed | 4 passed (5)");
        for input in [
            // count mismatch, a fake row in captured output, interrupted run
            run(ROWS, "1 failed | 3 passed (4)", "1 failed | 4 passed (5)"),
            run(ROWS, "1 failed | 2 passed (4)", "1 failed | 4 passed (5)"),
            run(ROWS, "1 failed | 2 passed (3)", "1 failed | 3 passed (4)"),
            good.replace(
                "AssertionError",
                " ✓ src/z.test.ts (1 test) 1ms\nAssertionError",
            ),
            good.split(" Test Files").next().unwrap().to_owned(),
            // watch mode, two runs, unknown labels, odd rows
            format!("{good}\n Waiting for file changes...\n"),
            format!("{good}{good}"),
            good.replace(
                "1 failed | 2 passed (3)",
                "1 failed | 2 passed | 1 weird (4)",
            ),
            good.replace("(3 tests) 5ms", "(3 tests) soon"),
            good.replace("src/a.test.ts (3", "src/a b.test.ts (3"),
            good.replace(" RUN  v3.0.0", "vitest run"),
        ] {
            assert!(summarize(&input).is_none(), "{input}");
        }
    }
}
