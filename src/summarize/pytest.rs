//! Recognize a complete verbose pytest run. Do not classify traceback lines as results.
//! Passing rows, the session header (platform, rootdir, ...), progress
//! columns and the warnings docs link are dropped; the original is kept.
//! A long failure block becomes `FAILED id`, `file:line > source` and its first
//! `E` line; warnings become counts per location and kind. Anything the parser
//! cannot account for stays verbatim.
use std::collections::{HashMap, HashSet};

fn heading(line: &str, title: &str) -> bool {
    line.starts_with("===") && line.ends_with("===") && line.trim_matches('=').trim() == title
}

/// `(name, status, row without its progress column)`.
fn row(line: &str) -> Option<(&str, &str, &str)> {
    let line = match line
        .strip_suffix("%]")
        .and_then(|row| row.rsplit_once(" ["))
    {
        Some((row, percent)) => {
            if percent.trim_start().parse::<u8>().ok()? > 100 {
                return None;
            }
            row.trim_end()
        }
        None => line,
    };
    // Parametrized ids may contain spaces inside `[...]`, so try every split.
    // Only SKIPPED and XFAIL may carry a `(reason)`.
    line.match_indices(' ').find_map(|(at, _)| {
        let (name, rest) = (&line[..at], &line[at + 1..]);
        let (status, reason) = rest.split_once(' ').unwrap_or((rest, ""));
        let (file, test) = name.split_once("::")?;
        let plain = name.split_once('[').map_or(name, |(plain, _)| plain);
        (file.ends_with(".py")
            && !test.is_empty()
            && !plain.contains(' ')
            && (plain == name || name.ends_with(']'))
            && matches!(
                status,
                "PASSED" | "FAILED" | "SKIPPED" | "XFAIL" | "XPASS" | "ERROR"
            )
            && (reason.is_empty()
                || matches!(status, "SKIPPED" | "XFAIL")
                    && reason.starts_with('(')
                    && reason.ends_with(')')))
        .then_some((name, status, line))
    })
}

/// `(counts, [passed, failed, skipped, xfailed], warnings)`.
fn totals(line: &str) -> Option<(&str, [usize; 4], usize)> {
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
    Some((
        counts,
        counts_by_status.map(Option::unwrap_or_default),
        warnings.unwrap_or_default(),
    ))
}

/// `path:line` of `path:line: rest`, with `rest`.
fn location(line: &str) -> Option<(&str, &str)> {
    let (at, rest) = line.split_once(": ")?;
    let (path, number) = at.rsplit_once(':')?;
    (!path.is_empty()
        && !path.contains(char::is_whitespace)
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit()))
    .then_some((at, rest))
}

/// First `E` line of a failure block.
fn first_error<'a>(block: &[&'a str]) -> Option<&'a str> {
    block
        .iter()
        .find_map(|line| line.strip_prefix("E ").map(str::trim))
}

/// `(crash location, > source, E lines)` of a single-frame long traceback,
/// or None for anything else (more frames, captured output, chained
/// exceptions). The E lines stop before pytest's `assert ...` introspection.
fn failure<'a>(block: &[&'a str]) -> Option<(&'a str, &'a str, Vec<&'a str>)> {
    let (mut source, mut errors, mut crash) = (None, Vec::new(), None);
    let mut errors_done = false;
    for &line in block {
        if crash.is_some() && !line.is_empty() {
            return None;
        }
        if line == "E" || line.starts_with("E ") {
            if source.is_none() || errors_done {
                return None;
            }
            errors.push(line[1..].trim());
            continue;
        }
        errors_done = !errors.is_empty();
        if let Some(code) = line.strip_prefix('>') {
            if source.replace(code.trim()).is_some() {
                return None;
            }
        } else if let Some((at, kind)) = location(line) {
            let kind = kind.trim();
            if errors.is_empty() || kind.is_empty() {
                return None;
            }
            crash = Some((line, at, kind));
        } else if !(line.is_empty()
            || line.starts_with(' ')
            || source.is_none()
                && line.split_once(" = ").is_some_and(|(name, _)| {
                    name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                }))
        {
            return None;
        }
    }
    let (line, at, kind) = crash?;
    errors.retain(|error| !error.is_empty());
    let introspection = errors.iter().position(|error| {
        error
            .strip_prefix("AssertionError: ")
            .unwrap_or(error)
            .starts_with("assert ")
    });
    errors.truncate(introspection.map_or(errors.len(), |at| at.max(1)));
    // Keep the exception type when the E line does not name it (`assert 2 == 1`).
    let at = if errors.first()?.starts_with(kind) {
        at
    } else {
        line
    };
    Some((at, source?, errors))
}

/// `(location, kind, count)` in first-seen order, when every group is ids, one
/// `  path:line: Kind: message` line and indented source lines.
fn warnings<'a>(section: &[&'a str], root: Option<&str>) -> Option<Vec<(&'a str, &'a str, usize)>> {
    let mut groups: Vec<(&str, &str, usize)> = Vec::new();
    let (mut ids, mut detailed) = (0, false);
    for &line in section {
        if line.is_empty() || line.starts_with("-- Docs: https://docs.pytest.org/") {
            if ids > 0 && !detailed {
                return None;
            }
            (ids, detailed) = (0, false);
        } else if detailed {
            // Only source lines may follow; a two-space line would continue a
            // multi-line message, which stays verbatim.
            line.starts_with("    ").then_some(())?;
        } else if !line.starts_with(' ') {
            // pytest folds ten or more ids into `file: N warnings`.
            ids += line
                .rsplit_once(": ")
                .and_then(|(_, n)| n.strip_suffix(" warnings").or(n.strip_suffix(" warning")))
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(1);
        } else {
            let (at, message) = location(line.strip_prefix("  ")?)?;
            let (kind, _) = message.split_once(':')?;
            if ids == 0
                || kind.is_empty()
                || kind.starts_with(|c: char| c.is_ascii_digit())
                || !kind
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.".contains(&b))
            {
                return None;
            }
            let at = root
                .and_then(|root| at.strip_prefix(root)?.strip_prefix('/'))
                .unwrap_or(at);
            match groups.iter_mut().find(|(a, k, _)| *a == at && *k == kind) {
                Some(group) => group.2 += ids,
                None => groups.push((at, kind, ids)),
            }
            detailed = true;
        }
    }
    (ids == 0 || detailed).then_some(groups)
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    let mut lines = text.lines();
    if !heading(lines.next()?, "test session starts") {
        return None;
    }
    let (summary, totals, warned) = totals(lines.next_back()?)?;
    let [passed, failed, _, _] = totals;
    let mut root = None;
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
        if let Some(dir) = line.strip_prefix("rootdir: ") {
            root = Some(dir);
        } else if !(line.starts_with("platform ")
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
    let mut failures = HashSet::new();
    let mut shown_rows = Vec::new();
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
            shown_rows.push((name, shown));
        }
        rows += 1;
    }
    if observed != totals {
        return None;
    }

    // Split the rest into `=== title ===` sections; the first has no title.
    let mut sections = vec![(None, Vec::new())];
    let mut has_details = false;
    for line in lines {
        if heading(line, "test session starts")
            || line
                .strip_prefix("collecting ... ")
                .unwrap_or(line)
                .starts_with("collected ")
        {
            return None;
        }
        if line.starts_with("===") && line.ends_with("===") {
            let title = line.trim_matches('=').trim();
            // A repeated title means captured output printed a heading.
            if sections
                .iter()
                .any(|(seen, _)| seen.is_some_and(|(seen, _)| seen == title))
            {
                return None;
            }
            has_details |= matches!(title, "FAILURES" | "short test summary info");
            sections.push((Some((title, line)), Vec::new()));
        } else if !has_details && row(line).is_some() {
            return None;
        } else {
            sections.last_mut()?.1.push(line);
        }
    }

    let verbatim = |output: &mut String, lines: &[&str]| {
        for line in lines {
            if !line.is_empty() && !line.starts_with("-- Docs: https://docs.pytest.org/") {
                output.push_str(line);
                output.push('\n');
            }
        }
    };
    let mut body = String::new();
    let mut compact = HashSet::new();
    let mut errors = HashMap::new();
    let mut has_error = false;
    let mut counted = None;
    for (title, section) in &sections {
        match title.map(|(title, _)| title) {
            Some("FAILURES") => {
                has_error |= first_error(section).is_some();
                // `____ name ____` starts a block; `_ _ _` separates frames.
                let mut starts: Vec<_> = (0..section.len())
                    .filter(|&i| section[i].starts_with("__") && section[i].ends_with("__"))
                    .collect();
                verbatim(
                    &mut body,
                    &section[..*starts.first().unwrap_or(&section.len())],
                );
                starts.push(section.len());
                for pair in starts.windows(2) {
                    let (header, block) = (section[pair[0]], &section[pair[0] + 1..pair[1]]);
                    let head = header.trim_matches('_').trim();
                    let mut ids = failures.iter().filter(|id: &&&str| {
                        id.split_once("::")
                            .is_some_and(|(_, test)| test.replace("::", ".") == head)
                    });
                    let id = ids.next().filter(|_| ids.next().is_none()).copied();
                    let error = first_error(block);
                    match (id, failure(block)) {
                        (Some(id), Some((at, source, lines))) => {
                            body.push_str(&format!("FAILED {id}\n{at} > {source}\n"));
                            for line in &lines {
                                body.push_str(&format!("E {line}\n"));
                            }
                            compact.insert(id);
                            errors.insert(id, lines[0]);
                        }
                        _ => {
                            verbatim(&mut body, &section[pair[0]..pair[1]]);
                            if let (Some(id), Some(error)) = (id, error) {
                                errors.insert(id, error);
                            }
                        }
                    }
                }
            }
            Some("warnings summary") => match warnings(section, root)
                .filter(|groups| groups.iter().map(|g| g.2).sum::<usize>() == warned)
            {
                Some(groups) => counted = Some(groups),
                None => verbatim(&mut body, &[&[title.unwrap().1], &section[..]].concat()),
            },
            Some("short test summary info") => {
                for (i, line) in section.iter().enumerate() {
                    // Drop a one-line `FAILED id - message` when the block above
                    // already shows that message (pytest may cut it with `...`).
                    // `-vv` and CI print multi-line messages, blank lines
                    // included; those stay. pytest puts no blank line between
                    // entries, so only the next entry or the end closes one.
                    let single = section.get(i + 1).is_none_or(|next| {
                        ["FAILED ", "ERROR ", "SKIPPED ", "XFAIL ", "XPASS "]
                            .iter()
                            .any(|entry| next.starts_with(entry))
                    });
                    let shown = single
                        && line
                            .strip_prefix("FAILED ")
                            .and_then(|s| s.split_once(" - "))
                            .is_some_and(|(id, message)| {
                                errors.get(id).is_some_and(|error: &&str| {
                                    *error == message
                                        || message
                                            .strip_suffix("...")
                                            .is_some_and(|p| error.starts_with(p))
                                })
                            });
                    if !shown {
                        verbatim(&mut body, &[line]);
                    }
                }
            }
            _ => {
                verbatim(
                    &mut body,
                    &title.map(|(_, line)| line).into_iter().collect::<Vec<_>>(),
                );
                verbatim(&mut body, section);
            }
        }
    }
    if failed > 0 && !has_error {
        return None;
    }
    let mut output = String::new();
    for (name, shown) in shown_rows {
        if !compact.contains(name) {
            output.push_str(shown);
            output.push('\n');
        }
    }
    output.push_str(&body);
    output.push_str(summary);
    if let Some(groups) = counted.filter(|groups| !groups.is_empty()) {
        let groups: Vec<_> = groups
            .iter()
            .map(|(at, kind, count)| format!("{count}× {at} {kind}"))
            .collect();
        output.push_str(&format!(" ({})", groups.join(", ")));
    }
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

    const FAILING: &str = "==== test session starts ====\nrootdir: /w\ncollected 3 items\na.py::test_x PASSED\na.py::test_y FAILED\na.py::test_z PASSED\n==== FAILURES ====\n____ test_y ____\n\n    def test_y():\n>       assert f()\nE       AssertionError: bad\nE       assert False\n\na.py:3: AssertionError\n==== warnings summary ====\na.py::test_x\na.py::test_z\n  /w/a.py:9: UserWarning: old\n    warn(\"old\")\n\n-- Docs: https://docs.pytest.org/en/stable/how-to/capture-warnings.html\n==== short test summary info ====\nFAILED a.py::test_y - AssertionError: bad\n==== 1 failed, 2 passed, 2 warnings in 0.02s ====\n";

    #[test]
    fn failure_blocks_and_warnings_collapse() {
        let (out, _) = summarize(FAILING).unwrap();
        assert_eq!(
            out,
            "FAILED a.py::test_y\na.py:3 > assert f()\nE AssertionError: bad\n1 failed, 2 passed, 2 warnings (2× a.py:9 UserWarning)\n"
        );
    }

    #[test]
    fn unreadable_blocks_stay_verbatim() {
        // No `>` line (a fixture error) keeps the whole block.
        let fixture = FAILING.replace(">       assert f()\n", "");
        let (out, _) = summarize(&fixture).unwrap();
        assert!(out.starts_with("a.py::test_y FAILED\n____ test_y ____\n    def test_y():\nE       AssertionError: bad\n"), "{out}");
        assert!(out.ends_with("(2× a.py:9 UserWarning)\n"), "{out}");
        // A warning without a `path:line:` location keeps the warnings section.
        let warning = FAILING.replace("/w/a.py:9: ", "somewhere: ");
        let (out, _) = summarize(&warning).unwrap();
        assert!(out.contains("==== warnings summary ====\na.py::test_x\na.py::test_z\n  somewhere: UserWarning: old\n"), "{out}");
        assert!(out.starts_with("FAILED a.py::test_y\n"), "{out}");
        assert!(out.ends_with("2 warnings\n"), "{out}");
        // Counts that do not add up to the total keep the section too.
        let (out, _) = summarize(&FAILING.replace("2 warnings in", "3 warnings in")).unwrap();
        assert!(out.contains("  /w/a.py:9: UserWarning: old\n"), "{out}");
        // Output after the crash line (captured stdout) keeps the block.
        let captured = FAILING.replace(
            "a.py:3: AssertionError\n",
            "a.py:3: AssertionError\n---- Captured stdout call ----\nhi\n",
        );
        assert!(summarize(&captured).unwrap().0.contains("hi\n"));
    }

    #[test]
    fn only_single_frame_blocks_collapse() {
        let frames = FAILING.replace(
            ">       assert f()\n",
            ">       assert f()\n\na.py:3: \n_ _ _ _\n\n    def f():\n>       g()\n",
        );
        assert!(
            summarize(&frames)
                .unwrap()
                .0
                .contains("a.py::test_y FAILED\n____ test_y ____\n")
        );
        let lines = FAILING.replace(
            "E       assert False\n",
            "E       more detail\nE       assert False\n",
        );
        assert!(summarize(&lines).unwrap().0.starts_with(
            "FAILED a.py::test_y\na.py:3 > assert f()\nE AssertionError: bad\nE more detail\n1 failed"
        ));
        // `-vv` and CI print the whole message under the summary entry.
        let long = FAILING.replace(
            " - AssertionError: bad\n",
            " - AssertionError: bad\nassert False\n",
        );
        assert!(
            summarize(&long)
                .unwrap()
                .0
                .contains("FAILED a.py::test_y - AssertionError: bad\nassert False\n")
        );
        // Blank lines inside such a message do not end the entry.
        let blank = FAILING.replace(
            " - AssertionError: bad\n",
            " - AssertionError: bad\n\n\ntail\n",
        );
        assert!(
            summarize(&blank)
                .unwrap()
                .0
                .contains("FAILED a.py::test_y - AssertionError: bad\ntail\n")
        );
        let heading = FAILING.replace(
            "E       AssertionError",
            "==== FAILURES ====\nE       AssertionError",
        );
        assert!(summarize(&heading).is_none());
    }
}
