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
fn location_row(line: &str) -> Option<&str> {
    let (rest, column) = line.trim_end().strip_prefix(" ❯ ")?.rsplit_once(':')?;
    let (path, row) = rest.rsplit_once(':')?;
    (!path.is_empty() && number(row) && number(column)).then_some(row)
}
fn frame_row(line: &str) -> Option<&str> {
    let (row, code) = line.strip_prefix(' ')?.trim_start().split_once('|')?;
    if row.is_empty() {
        code.trim_end().trim_start().starts_with('^').then_some(row)
    } else {
        number(row).then_some(row)
    }
}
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
fn start_time(line: &str) -> bool {
    line.trim_end()
        .strip_prefix("   Start at  ")
        .is_some_and(|time| {
            time.len() == 8 && time.bytes().all(|c| c.is_ascii_digit() || c == b':')
        })
}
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

fn failing_file(line: &str) -> bool {
    line.strip_prefix(" ❯ ")
        .and_then(|rest| rest.split_once(" ("))
        .is_some_and(|(path, counts)| {
            !path.is_empty() && !path.contains(char::is_whitespace) && counts.contains(" failed")
        })
}

fn tree_row(line: &str) -> bool {
    line.starts_with("   ")
        && ["❯ ", "× ", "✓ ", "↓ ", "→ "]
            .iter()
            .any(|mark| line.trim_start().starts_with(mark))
}

fn failed_tests_header(line: &str) -> bool {
    line.trim_end()
        .trim_matches('⎯')
        .trim()
        .strip_prefix("Failed Tests ")
        .is_some_and(number)
}

fn total(line: &str, label: &str) -> String {
    let rest = line.trim().strip_prefix(label).unwrap_or_default();
    format!("{label} {}\n", rest.trim_start())
}

fn compact(block: &[&str]) -> Option<String> {
    let (fail, rest) = block.split_first()?;
    let (message, rest) = rest.split_first()?;
    if message.trim().is_empty()
        || message.starts_with(' ')
        || message.starts_with("Error: Snapshot ")
    {
        return None;
    }
    let mut output = format!(
        "FAIL {}{message}",
        fail.strip_prefix(" FAIL ")?.trim_start()
    );
    let (mut located, mut diff) = (false, false);
    for (index, line) in rest.iter().enumerate() {
        if location_row(line).is_some() {
            output.push_str(&line[1..]);
            located = true;
        } else if !located
            && (diff || line.starts_with("- Expected"))
            && line.starts_with(['-', '+', ' '])
        {
            diff = true;
        } else if !(line.trim().is_empty()
            || located && frame_row(line).is_some()
            || closing_separator(line) && index + 1 == rest.len())
        {
            return None;
        }
    }
    located.then_some(output)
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
    let start = lines.iter().position(|line| !line.trim().is_empty())?;
    if !lines[start].starts_with(" RUN  v") || text.matches(" RUN  v").count() != 1 {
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
    let tests = summary
        + 1
        + lines[summary + 1..]
            .iter()
            .position(|line| !line.trim().is_empty())?;
    let tests_passed = passed(lines[tests], "Tests")?;

    let report = lines
        .iter()
        .position(|line| line.starts_with('⎯') || line.starts_with(" FAIL "))
        .unwrap_or(summary)
        .min(summary);
    if lines[report..]
        .iter()
        .any(|line| passing_file(line).is_some())
    {
        return None;
    }
    let mut output = String::with_capacity(text.len());
    let (mut folded, mut kept, mut folded_tests) = (0, 0, 0usize);
    let (mut frame, mut tree, mut raw_until) = (None, false, 0);
    let mut next = 0;
    while let Some(&line) = lines.get(next) {
        let index = next;
        next += 1;
        if index == start {
            continue;
        }
        if index == summary {
            output.push_str(&total(line, "Test Files"));
            continue;
        }
        if index == tests {
            output.push_str(&total(line, "Tests"));
            continue;
        }
        if index > summary {
            if start_time(line) || line.starts_with("   Duration  ") {
                continue;
            }
            if line.starts_with("    Isolate  ")
                && lines
                    .get(next)
                    .is_some_and(|after| after.starts_with("             at least "))
            {
                next += 1;
                continue;
            }
        }
        if index >= report && index < summary {
            if line.starts_with(" FAIL ") {
                let end = (next..summary)
                    .find(|&at| lines[at].starts_with(" FAIL ") || lines[at].starts_with('⎯'))
                    .map_or(summary, |at| at + usize::from(closing_separator(lines[at])));
                if let Some(short) = compact(&lines[index..end]) {
                    output.push_str(&short);
                    next = end;
                    continue;
                }
                raw_until = end;
            }
            if let Some(failing) = frame
                && let Some(row) = frame_row(line)
            {
                if row == failing {
                    output.push_str(line);
                }
                continue;
            }
            frame = location_row(line);
            if closing_separator(line) || failed_tests_header(line) {
                continue;
            }
        }
        if report < summary && index < report {
            if failing_file(line) {
                tree = true;
                continue;
            }
            tree = tree && tree_row(line);
            if tree {
                continue;
            }
        }
        match passing_file(line) {
            Some((tests, true)) => {
                folded += 1;
                folded_tests = folded_tests.checked_add(tests)?;
                continue;
            }
            Some((_, false)) => kept += 1,
            None => {}
        }
        if line.trim().is_empty() && index >= raw_until {
            continue;
        }
        output.push_str(line);
    }
    if (folded + kept != files_passed && folded + kept != 0) || folded_tests > tests_passed {
        return None;
    }
    let omitted = lines.len() - output.lines().count();
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::summarize;

    fn run(rows: &str, files: &str, tests: &str) -> String {
        format!(
            " RUN  v3.0.0 /work\n\n{rows} ❯ src/b.test.ts (1 test | 1 failed) 8ms\n   × b > fails 2ms\n\n\
             ⎯⎯⎯ Failed Tests 1 ⎯⎯⎯\n\n FAIL  src/b.test.ts > b > fails\n\
             AssertionError: expected 1 to be 2\n ❯ src/b.test.ts:5:15\n\n\
             \x20Test Files  {files}\n      Tests  {tests}\n"
        )
    }

    fn short(rows: &str, files: &str, tests: &str) -> String {
        format!(
            "{rows}FAIL src/b.test.ts > b > fails\nAssertionError: expected 1 to be 2\n\
             ❯ src/b.test.ts:5:15\nTest Files {files}\nTests {tests}\n"
        )
    }

    const ROWS: &str = " ✓ src/a.test.ts (3 tests) 5ms\n ✓ src/c.test.ts (1 test) 1ms\n";
    const FILES: &str = "1 failed | 2 passed (3)";
    const TESTS: &str = "1 failed | 4 passed (5)";

    #[test]
    fn keeps_each_failure_as_test_message_and_location() {
        let input = run(ROWS, FILES, TESTS);
        assert_eq!(summarize(&input), Some((short("", FILES, TESTS), 10)));
        let skipped =
            " ✓ src/a.test.ts (3 tests) 5ms\n ✓ src/s.test.ts (2 tests | 1 skipped) 1ms\n";
        let tests = "1 failed | 4 passed | 1 skipped (6)";
        let (output, _) = summarize(&run(skipped, FILES, tests)).unwrap();
        assert_eq!(
            output,
            short(" ✓ src/s.test.ts (2 tests | 1 skipped) 1ms\n", FILES, tests)
        );
    }

    #[test]
    fn drops_diff_frame_separator_and_timing() {
        let plain = run("", FILES, TESTS);
        let input = plain.replace(
            " ❯ src/b.test.ts:5:15\n",
            "\n- Expected\n+ Received\n\n  {\n-   \"a\": 2,\n+   \"a\": 1,\n  }\n\n\
             \x20❯ src/b.test.ts:5:15\n      4|   test(\"fails\", () => {\n      5|     expect(1).toBe(2);\n\
             \x20      |               ^\n      6|   });\n\n⎯⎯⎯⎯⎯⎯[1/1]⎯\n",
        ) + "   Start at  08:32:03\n   Duration  300ms\n\n    Isolate  3 workers spawned\n\
             \x20            at least ~1ms faster with isolate: false\n";
        let (output, _) = summarize(&input).unwrap();
        assert_eq!(output, short("", FILES, TESTS));
    }

    #[test]
    fn blocks_without_one_line_message_and_location_stay_whole() {
        let plain = run("", FILES, TESTS);
        let location = " ❯ src/b.test.ts:5:15\n";
        for (from, to) in [
            (location, ""),
            ("AssertionError", "   Start at  08:32:03\nAssertionError"),
            ("AssertionError", "      4| text\nAssertionError"),
            (
                "AssertionError: expected 1 to be 2",
                "Error: Snapshot `b 1` mismatched",
            ),
            (location, "second line\n ❯ src/b.test.ts:5:15\n"),
            (location, "\nnote\n ❯ src/b.test.ts:5:15\n"),
        ] {
            let input = plain.replace(from, to);
            let block = &input[input.find(" FAIL ").unwrap()..input.find(" Test Files").unwrap()];
            let (output, _) = summarize(&input).unwrap();
            assert_eq!(
                output,
                format!("{block}Test Files {FILES}\nTests {TESTS}\n")
            );
        }
    }

    #[test]
    fn uncertain_runs_pass_through() {
        let good = run(ROWS, FILES, TESTS);
        for input in [
            run(ROWS, "1 failed | 3 passed (4)", TESTS),
            run(ROWS, "1 failed | 2 passed (4)", TESTS),
            run(ROWS, FILES, "1 failed | 3 passed (4)"),
            good.replace(
                "AssertionError",
                " ✓ src/z.test.ts (1 test) 1ms\nAssertionError",
            ),
            good.replace(
                " ❯ src/b.test.ts:5:15\n",
                "\n- Expected\n+ Received\n\n ✓ src/z.test.ts (1 test) 1ms\n\n ❯ src/b.test.ts:5:15\n",
            ),
            good.split(" Test Files").next().unwrap().to_owned(),
            format!("{good}\n Waiting for file changes...\n"),
            format!("{good}{good}"),
            good.replace(FILES, "1 failed | 2 passed | 1 weird (4)"),
            good.replace("(3 tests) 5ms", "(3 tests) soon"),
            good.replace("src/a.test.ts (3", "src/a b.test.ts (3"),
            good.replace(" RUN  v3.0.0", "vitest run"),
        ] {
            assert!(summarize(&input).is_none(), "{input}");
        }
    }
}
