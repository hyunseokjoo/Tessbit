use std::{
    collections::{HashMap, HashSet},
    str::Lines,
};

const SESSION_START: &str = "test session starts";
const VERBOSE_COLLECTING_PREFIX: &str = "collecting ... ";
const WARNINGS_DOCS_PREFIX: &str = "-- Docs: https://docs.pytest.org/";
const WARNING_LOCATION_INDENT: &str = "  ";
const WARNING_SOURCE_INDENT: &str = "    ";

struct Totals<'a> {
    counts: &'a str,
    by_status: [usize; 4],
    warnings: usize,
}

struct Header<'a> {
    collected: usize,
    root: Option<&'a str>,
}

struct Row<'a> {
    id: &'a str,
    status: &'a str,
    without_progress: &'a str,
}

struct ResultRows<'a> {
    failed_ids: HashSet<&'a str>,
    not_passed: Vec<Row<'a>>,
}

struct Section<'a> {
    heading: Option<&'a str>,
    lines: Vec<&'a str>,
}

struct SingleFrameFailure<'a> {
    location: &'a str,
    source: &'a str,
    errors: Vec<&'a str>,
}

#[derive(Default)]
struct RenderedFailures<'a> {
    collapsed_ids: HashSet<&'a str>,
    first_errors: HashMap<&'a str, &'a str>,
}

struct WarningGroup<'a> {
    location: &'a str,
    kind: &'a str,
    count: usize,
}

fn title(line: &str) -> Option<&str> {
    (line.starts_with("===") && line.ends_with("===")).then(|| line.trim_matches('=').trim())
}

fn collected(line: &str) -> Option<&str> {
    line.strip_prefix(VERBOSE_COLLECTING_PREFIX)
        .unwrap_or(line)
        .strip_prefix("collected ")
}

fn row(line: &str) -> Option<Row<'_>> {
    let without_progress = match line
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
    without_progress
        .match_indices(' ')
        .find_map(|(space, _)| row_split_at(without_progress, space))
}

fn row_split_at(line: &str, space: usize) -> Option<Row<'_>> {
    let (id, rest) = (&line[..space], &line[space + 1..]);
    let (status, reason) = rest.split_once(' ').unwrap_or((rest, ""));
    let (file, test) = id.split_once("::")?;
    let before_parameters = id.split_once('[').map_or(id, |(before, _)| before);
    let id_is_complete = file.ends_with(".py")
        && !test.is_empty()
        && !before_parameters.contains(' ')
        && (before_parameters == id || id.ends_with(']'));
    let status_is_known = matches!(
        status,
        "PASSED" | "FAILED" | "SKIPPED" | "XFAIL" | "XPASS" | "ERROR"
    );
    let status_may_have_reason = matches!(status, "SKIPPED" | "XFAIL");
    let reason_is_valid = reason.is_empty()
        || status_may_have_reason && reason.starts_with('(') && reason.ends_with(')');
    (id_is_complete && status_is_known && reason_is_valid).then_some(Row {
        id,
        status,
        without_progress: line,
    })
}

fn totals(line: &str) -> Option<Totals<'_>> {
    let clean = line.trim_matches('=').trim();
    let (counts, elapsed) = clean.rsplit_once(" in ")?;
    if !elapsed.strip_suffix('s')?.parse::<f64>().ok()?.is_finite() {
        return None;
    }
    let mut by_status = [None; 4];
    let mut warnings = None;
    for field in counts.split(", ") {
        let (number, label) = field.split_once(' ')?;
        let target = match label {
            "passed" => &mut by_status[0],
            "failed" => &mut by_status[1],
            "skipped" => &mut by_status[2],
            "xfailed" => &mut by_status[3],
            "warning" | "warnings" => &mut warnings,
            _ => return None,
        };
        if target.replace(number.parse::<usize>().ok()?).is_some() {
            return None;
        }
    }
    Some(Totals {
        counts,
        by_status: by_status.map(Option::unwrap_or_default),
        warnings: warnings.unwrap_or_default(),
    })
}

fn split_location(line: &str) -> Option<(&str, &str)> {
    let (at, rest) = line.split_once(": ")?;
    let (path, number) = at.rsplit_once(':')?;
    (!path.is_empty()
        && !path.contains(char::is_whitespace)
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit()))
    .then_some((at, rest))
}

fn first_error<'a>(block: &[&'a str]) -> Option<&'a str> {
    block
        .iter()
        .find_map(|line| line.strip_prefix("E ").map(str::trim))
}

fn single_frame_failure<'a>(block: &[&'a str]) -> Option<SingleFrameFailure<'a>> {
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
        } else if let Some((at, kind)) = split_location(line) {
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
    let error_names_the_exception = errors.first()?.starts_with(kind);
    Some(SingleFrameFailure {
        location: if error_names_the_exception { at } else { line },
        source: source?,
        errors,
    })
}

fn single_or_folded_id_count(line: &str) -> usize {
    line.rsplit_once(": ")
        .and_then(|(_, n)| n.strip_suffix(" warnings").or(n.strip_suffix(" warning")))
        .and_then(|n| n.parse().ok())
        .unwrap_or(1)
}

fn warning_groups<'a>(section: &[&'a str], root: Option<&str>) -> Option<Vec<WarningGroup<'a>>> {
    let mut groups: Vec<WarningGroup> = Vec::new();
    let (mut ids, mut detailed) = (0, false);
    for &line in section {
        if line.is_empty() || line.starts_with(WARNINGS_DOCS_PREFIX) {
            if ids > 0 && !detailed {
                return None;
            }
            (ids, detailed) = (0, false);
        } else if detailed {
            line.starts_with(WARNING_SOURCE_INDENT).then_some(())?;
        } else if !line.starts_with(' ') {
            ids += single_or_folded_id_count(line);
        } else {
            let (at, message) = split_location(line.strip_prefix(WARNING_LOCATION_INDENT)?)?;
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
            let location = root
                .and_then(|root| at.strip_prefix(root)?.strip_prefix('/'))
                .unwrap_or(at);
            match groups
                .iter_mut()
                .find(|group| group.location == location && group.kind == kind)
            {
                Some(group) => group.count += ids,
                None => groups.push(WarningGroup {
                    location,
                    kind,
                    count: ids,
                }),
            }
            detailed = true;
        }
    }
    (ids == 0 || detailed).then_some(groups)
}

fn header<'a>(lines: &mut Lines<'a>) -> Option<Header<'a>> {
    let mut root = None;
    loop {
        let line = lines.next()?;
        if let Some(collected) = collected(line) {
            let (size, unit) = collected.split_once(' ')?;
            if !matches!(unit, "item" | "items") {
                return None;
            }
            return Some(Header {
                collected: size.parse().ok()?,
                root,
            });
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
    }
}

fn result_rows<'a>(
    lines: &mut Lines<'a>,
    collected: usize,
    expected_by_status: [usize; 4],
) -> Option<ResultRows<'a>> {
    let mut failed_ids = HashSet::new();
    let mut not_passed = Vec::new();
    let mut rows = 0;
    let mut by_status = [0; 4];
    while rows < collected {
        let line = lines.next()?;
        if line.is_empty() {
            continue;
        }
        let row = row(line)?;
        let index = match row.status {
            "PASSED" => 0,
            "FAILED" if failed_ids.insert(row.id) => 1,
            "SKIPPED" => 2,
            "XFAIL" => 3,
            _ => return None,
        };
        by_status[index] += 1;
        if row.status != "PASSED" {
            not_passed.push(row);
        }
        rows += 1;
    }
    (by_status == expected_by_status).then_some(ResultRows {
        failed_ids,
        not_passed,
    })
}

impl<'a> Section<'a> {
    fn title(&self) -> Option<&'a str> {
        self.heading.and_then(title)
    }

    fn push_verbatim(&self, output: &mut String) {
        push_verbatim(output, self.heading.as_slice());
        push_verbatim(output, &self.lines);
    }
}

fn sections<'a>(lines: Lines<'a>) -> Option<Vec<Section<'a>>> {
    let mut sections = vec![Section {
        heading: None,
        lines: Vec::new(),
    }];
    let mut has_details = false;
    for line in lines {
        if collected(line).is_some() {
            return None;
        }
        if let Some(title) = title(line) {
            let printed_by_captured_output = title == SESSION_START
                || sections
                    .iter()
                    .any(|section| section.title() == Some(title));
            if printed_by_captured_output {
                return None;
            }
            has_details |= matches!(title, "FAILURES" | "short test summary info");
            sections.push(Section {
                heading: Some(line),
                lines: Vec::new(),
            });
        } else if !has_details && row(line).is_some() {
            return None;
        } else {
            sections.last_mut()?.lines.push(line);
        }
    }
    Some(sections)
}

fn push_verbatim(output: &mut String, lines: &[&str]) {
    for line in lines {
        if !line.is_empty() && !line.starts_with(WARNINGS_DOCS_PREFIX) {
            output.push_str(line);
            output.push('\n');
        }
    }
}

fn is_failure_block_header(line: &str) -> bool {
    line.starts_with("__") && line.ends_with("__")
}

fn only_id_named<'a>(header: &str, failed_ids: &HashSet<&'a str>) -> Option<&'a str> {
    let name = header.trim_matches('_').trim();
    let mut ids = failed_ids.iter().filter(|id| {
        id.split_once("::")
            .is_some_and(|(_, test)| test.replace("::", ".") == name)
    });
    ids.next().filter(|_| ids.next().is_none()).copied()
}

fn render_failures<'a>(
    body: &mut String,
    section: &[&'a str],
    failed_ids: &HashSet<&'a str>,
) -> RenderedFailures<'a> {
    let mut rendered = RenderedFailures::default();
    let mut starts: Vec<_> = (0..section.len())
        .filter(|&i| is_failure_block_header(section[i]))
        .collect();
    starts.push(section.len());
    push_verbatim(body, &section[..starts[0]]);
    for pair in starts.windows(2) {
        let block = &section[pair[0]..pair[1]];
        let (header, details) = (block[0], &block[1..]);
        let id = only_id_named(header, failed_ids);
        if let (Some(id), Some(failure)) = (id, single_frame_failure(details)) {
            let SingleFrameFailure {
                location,
                source,
                errors,
            } = failure;
            body.push_str(&format!("FAILED {id}\n{location} > {source}\n"));
            for error in &errors {
                body.push_str(&format!("E {error}\n"));
            }
            rendered.collapsed_ids.insert(id);
            rendered.first_errors.insert(id, errors[0]);
        } else {
            push_verbatim(body, block);
            if let (Some(id), Some(error)) = (id, first_error(details)) {
                rendered.first_errors.insert(id, error);
            }
        }
    }
    rendered
}

fn render_warnings(section: &[&str], root: Option<&str>, expected: usize) -> Option<String> {
    let groups = warning_groups(section, root)?;
    if groups.iter().map(|group| group.count).sum::<usize>() != expected {
        return None;
    }
    if groups.is_empty() {
        return Some(String::new());
    }
    let groups: Vec<_> = groups
        .iter()
        .map(|group| format!("{}× {} {}", group.count, group.location, group.kind))
        .collect();
    Some(format!(" ({})", groups.join(", ")))
}

fn starts_short_summary_entry(line: &str) -> bool {
    ["FAILED ", "ERROR ", "SKIPPED ", "XFAIL ", "XPASS "]
        .iter()
        .any(|entry| line.starts_with(entry))
}

fn repeats_shown_error(entry: &str, first_errors: &HashMap<&str, &str>) -> bool {
    entry
        .strip_prefix("FAILED ")
        .and_then(|entry| entry.split_once(" - "))
        .is_some_and(|(id, message)| {
            first_errors.get(id).is_some_and(|error| {
                *error == message
                    || message
                        .strip_suffix("...")
                        .is_some_and(|cut| error.starts_with(cut))
            })
        })
}

fn render_short_summary(body: &mut String, section: &[&str], first_errors: &HashMap<&str, &str>) {
    for (i, line) in section.iter().enumerate() {
        let is_single_line_entry = section
            .get(i + 1)
            .is_none_or(|next| starts_short_summary_entry(next));
        if !(is_single_line_entry && repeats_shown_error(line, first_errors)) {
            push_verbatim(body, &[line]);
        }
    }
}

pub(super) fn summarize(text: &str) -> Option<(String, usize)> {
    let mut lines = text.lines();
    if title(lines.next()?) != Some(SESSION_START) {
        return None;
    }
    let totals = totals(lines.next_back()?)?;
    let [passed, failed, _, _] = totals.by_status;
    let Header { collected, root } = header(&mut lines)?;
    let total = totals
        .by_status
        .into_iter()
        .try_fold(0, usize::checked_add)?;
    if passed == 0 || total != collected {
        return None;
    }
    let rows = result_rows(&mut lines, collected, totals.by_status)?;
    let sections = sections(lines)?;
    let has_error = sections.iter().any(|section| {
        section.title() == Some("FAILURES") && first_error(&section.lines).is_some()
    });
    if failed > 0 && !has_error {
        return None;
    }

    let mut body = String::new();
    let mut failures = RenderedFailures::default();
    let mut warning_counts = String::new();
    for section in &sections {
        match section.title() {
            Some("FAILURES") => {
                failures = render_failures(&mut body, &section.lines, &rows.failed_ids);
            }
            Some("warnings summary") => {
                match render_warnings(&section.lines, root, totals.warnings) {
                    Some(counts) => warning_counts = counts,
                    None => section.push_verbatim(&mut body),
                }
            }
            Some("short test summary info") => {
                render_short_summary(&mut body, &section.lines, &failures.first_errors);
            }
            _ => section.push_verbatim(&mut body),
        }
    }

    let mut output = String::new();
    for row in rows.not_passed {
        if !failures.collapsed_ids.contains(row.id) {
            output.push_str(row.without_progress);
            output.push('\n');
        }
    }
    output.push_str(&body);
    output.push_str(totals.counts);
    output.push_str(&warning_counts);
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
        let fixture_error_without_source = FAILING.replace(">       assert f()\n", "");
        let (out, _) = summarize(&fixture_error_without_source).unwrap();
        assert!(out.starts_with("a.py::test_y FAILED\n____ test_y ____\n    def test_y():\nE       AssertionError: bad\n"), "{out}");
        assert!(out.ends_with("(2× a.py:9 UserWarning)\n"), "{out}");
        let warning_without_location = FAILING.replace("/w/a.py:9: ", "somewhere: ");
        let (out, _) = summarize(&warning_without_location).unwrap();
        assert!(out.contains("==== warnings summary ====\na.py::test_x\na.py::test_z\n  somewhere: UserWarning: old\n"), "{out}");
        assert!(out.starts_with("FAILED a.py::test_y\n"), "{out}");
        assert!(out.ends_with("2 warnings\n"), "{out}");
        let unexplained_warning_total = FAILING.replace("2 warnings in", "3 warnings in");
        let (out, _) = summarize(&unexplained_warning_total).unwrap();
        assert!(out.contains("  /w/a.py:9: UserWarning: old\n"), "{out}");
        let output_after_crash_line = FAILING.replace(
            "a.py:3: AssertionError\n",
            "a.py:3: AssertionError\n---- Captured stdout call ----\nhi\n",
        );
        assert!(
            summarize(&output_after_crash_line)
                .unwrap()
                .0
                .contains("hi\n")
        );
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
        let multi_line_summary_message = FAILING.replace(
            " - AssertionError: bad\n",
            " - AssertionError: bad\nassert False\n",
        );
        assert!(
            summarize(&multi_line_summary_message)
                .unwrap()
                .0
                .contains("FAILED a.py::test_y - AssertionError: bad\nassert False\n")
        );
        let blank_lines_inside_summary_message = FAILING.replace(
            " - AssertionError: bad\n",
            " - AssertionError: bad\n\n\ntail\n",
        );
        assert!(
            summarize(&blank_lines_inside_summary_message)
                .unwrap()
                .0
                .contains("FAILED a.py::test_y - AssertionError: bad\ntail\n")
        );
        let heading_in_captured_output = FAILING.replace(
            "E       AssertionError",
            "==== FAILURES ====\nE       AssertionError",
        );
        assert!(summarize(&heading_in_captured_output).is_none());
    }

    #[test]
    fn multi_line_warning_messages_stay_verbatim() {
        let message = FAILING.replace("UserWarning: old\n", "UserWarning: old\n  second line\n");
        let (out, _) = summarize(&message).unwrap();
        assert!(
            out.contains("  /w/a.py:9: UserWarning: old\n  second line\n"),
            "{out}"
        );
    }

    #[test]
    fn folded_warning_ids_count_every_warning() {
        let folded = FAILING
            .replace(
                "a.py::test_x\na.py::test_z\n  /w",
                "a.py: 12 warnings\n  /w",
            )
            .replace("2 warnings in", "12 warnings in");
        let (out, _) = summarize(&folded).unwrap();
        assert!(out.ends_with("(12× a.py:9 UserWarning)\n"), "{out}");
    }

    #[test]
    fn error_without_exception_name_keeps_it_after_the_location() {
        let unnamed = FAILING.replace("E       AssertionError: bad\n", "");
        let (out, _) = summarize(&unnamed).unwrap();
        assert!(
            out.starts_with(
                "FAILED a.py::test_y\na.py:3: AssertionError > assert f()\nE assert False\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn parametrized_ids_may_contain_spaces() {
        let spaced = OK.replace("test_one PASSED", "test_one[a b] PASSED");
        assert_eq!(summarize(&spaced), Some(("1 passed\n".into(), 4)));
    }
}
