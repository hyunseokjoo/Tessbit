use super::cargo;

fn group_size(line: &str) -> Option<usize> {
    let size = line.strip_prefix("running ")?;
    size.strip_suffix(" tests")
        .or_else(|| size.strip_suffix(" test"))?
        .parse()
        .ok()
}

fn totals(line: &str) -> Option<[usize; 4]> {
    let (state, fields) = line.strip_prefix("test result: ")?.split_once(". ")?;
    let mut fields = fields.split("; ");
    let mut count = |suffix| fields.next()?.strip_suffix(suffix)?.parse::<usize>().ok();
    let [passed, failed, ignored] = [count(" passed")?, count(" failed")?, count(" ignored")?];
    if count(" measured")? != 0 || state != if failed == 0 { "ok" } else { "FAILED" } {
        return None;
    }
    let result = [passed, failed, ignored, count(" filtered out")?];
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

fn plausible_name(name: &str) -> bool {
    let plain = |s: &str| !s.is_empty() && !s.contains(char::is_whitespace);
    !name.contains(": ")
        && !name.contains(" test ")
        && (plain(name)
            || name
                .split_once(" - ")
                .is_some_and(|(file, item)| plain(file) && item.contains(" (line ")))
}

struct Group {
    shown: String,
    totals: [usize; 4],
    len: usize,
}

fn group(size: usize, text: &str) -> Option<Group> {
    let mut lines = text.split_inclusive('\n');
    let mut shown = String::new();
    let mut len = 0;
    let mut seen = [0; 3];
    let mut failed = Vec::new();
    for _ in 0..size {
        let row = lines.next()?;
        len += row.len();
        let (name, status) = row.trim_end().strip_prefix("test ")?.split_once(" ... ")?;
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
        shown.push_str(row);
    }
    let mut in_details = false;
    let mut last_header = None;
    loop {
        let detail = lines.next()?;
        len += detail.len();
        if detail.starts_with("running ") {
            return None;
        }
        if detail.starts_with("test result:") {
            let totals = totals(detail.trim_end())?;
            if totals[..3] != seen {
                return None;
            }
            failed.sort_unstable();
            if let Some((start, end)) = last_header
                && {
                    let mut listed: Vec<_> =
                        shown[end..].trim_end().lines().map(str::trim).collect();
                    listed.sort_unstable();
                    listed == failed
                }
            {
                shown.replace_range(start..end, "");
            }
            shown.push_str(detail);
            return Some(Group { shown, totals, len });
        }
        if detail.trim_end() == "failures:" && !failed.is_empty() {
            if in_details {
                last_header = Some((shown.len(), shown.len() + detail.len()));
            }
            in_details = true;
        } else if !in_details && !detail.trim().is_empty() {
            return None;
        }
        shown.push_str(detail);
    }
}

fn suite_header(line: &str) -> bool {
    let command = line.trim_end().strip_prefix("     Running `");
    let builds = command.is_some_and(|command| {
        command.contains("rustc --crate-name ")
            || command
                .rsplit('/')
                .next()
                .is_some_and(|name| name.starts_with("build-script-"))
    });
    !builds && (line.starts_with("     Running ") || line.starts_with("   Doc-tests "))
}

fn runs_doctests(line: &str, before: &str) -> bool {
    line.starts_with("     Running `")
        && line.contains("rustdoc --")
        && before
            .lines()
            .next_back()
            .is_some_and(|header| header.starts_with("   Doc-tests "))
}

pub(super) fn tests(text: &str) -> Option<(String, usize)> {
    let mut output = String::new();
    let mut sum = [0; 4];
    let mut suites = 0;
    let mut folded = false;
    let mut unverified = false;
    let mut open = false;
    let mut header = false;
    let mut kept = 0;
    let mut verbatim = 0;
    let mut at = 0;
    while let Some(line) = text[at..].split_inclusive('\n').next() {
        at += line.len();
        let bare = line.trim_end();
        if !open && let Some(size) = group_size(bare) {
            header = false;
            if let Some(mut group) = group(size, &text[at..]) {
                suites += 1;
                for (sum, count) in sum.iter_mut().zip(group.totals) {
                    *sum += count;
                }
                if group.totals[1] + group.totals[2] == 0 {
                    output.truncate(kept);
                    folded = true;
                    group.len += text[at + group.len..]
                        .split_inclusive('\n')
                        .take_while(|line| line.trim_end().is_empty())
                        .map(str::len)
                        .sum::<usize>();
                } else {
                    output.push_str(line);
                    output.push_str(&group.shown);
                    kept = output.len();
                }
                at += group.len;
                continue;
            }
            open = true;
            unverified = true;
        } else if suite_header(line) {
            if header && !runs_doctests(line, &text[..at - line.len()]) {
                unverified = true;
                kept = output.len();
            }
            header = true;
            output.push_str(line);
            continue;
        } else if line.starts_with("    Finished `")
            && output.len() + line.len() == at
            && !(open || header || unverified || suites > 0)
            && let Some((build, _)) = cargo::summarize(&text[..at])
        {
            output = build;
            output.truncate(output.len() - line.len());
            kept = output.len();
            continue;
        } else if open {
            open = !line.starts_with("test result:")
                && !line.starts_with("error: test failed, to rerun pass ");
        } else if line.starts_with("test result:")
            || (line.starts_with("test ") && line.contains(" ... "))
        {
            output.truncate(verbatim);
            output.push_str(&text[verbatim..at]);
            verbatim = at;
            sum = [0; 4];
            suites = 0;
            folded = false;
            unverified = true;
            header = false;
            kept = output.len();
            continue;
        }
        output.push_str(line);
        if !bare.is_empty() {
            kept = output.len();
        }
    }
    if suites == 0 {
        return None;
    }
    let omitted = text.lines().count() - output.lines().count();
    if folded {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        let [passed, failed, ignored, filtered] = sum;
        let plural = if suites == 1 { "" } else { "s" };
        let rest = format!("{ignored} ignored; {filtered} filtered out");
        output.push_str(&if !(unverified || header) {
            format!("cargo test: {passed} passed; {failed} failed; {rest} ({suites} suite{plural})\n")
        } else {
            let failed = if failed == 0 {
                String::new()
            } else {
                format!("{failed} failed; ")
            };
            format!("cargo test: unverified suites above are not counted, read their results; {suites} verified suite{plural}: {passed} passed; {failed}{rest}\n")
        });
    }
    Some((output, omitted))
}

#[cfg(test)]
mod tests {
    use super::tests;

    const MIXED: &str = "running 3 tests\ntest a ... ok\ntest b ... ignored, slow\ntest c ... FAILED\n\
        failures:\ntest keep ... ok\ntest result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.1s\n";
    const BUILD: &str = "   Compiling demo v0.1.0 (/work/demo)\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 1.81s\n";
    const RERUN: &str = "error: test failed, to rerun pass `--test broken`\n";

    fn passing(names: &[&str], filtered: usize) -> String {
        let rows: String = names
            .iter()
            .map(|name| format!("test {name} ... ok\n"))
            .collect();
        format!(
            "\nrunning {} test{}\n{rows}\ntest result: ok. {} passed; 0 failed; 0 ignored; 0 measured; {filtered} filtered out; finished in 0.01s\n\n",
            names.len(),
            if names.len() == 1 { "" } else { "s" },
            names.len(),
        )
    }

    fn suite(name: &str, group: &str) -> String {
        format!("     Running tests/{name}.rs (target/debug/deps/{name}-0123456789abcdef)\n{group}")
    }

    fn partial(suites: usize, passed: usize) -> String {
        format!(
            "cargo test: unverified suites above are not counted, read their results; {suites} verified suite{}: {passed} passed; 0 ignored; 0 filtered out\n",
            if suites == 1 { "" } else { "s" }
        )
    }

    fn check(input: &str) -> String {
        let (short, omitted) = tests(input).unwrap();
        let added = short
            .lines()
            .filter(|l| l.starts_with("cargo test: "))
            .count();
        assert!(added <= 1);
        assert_eq!(
            input.lines().count() - omitted,
            short.lines().count() - added,
            "{short}"
        );
        short
    }

    #[test]
    fn folds_passing_suites_and_build_progress_into_one_total() {
        let input = format!(
            "{BUILD}{}{}{}   Doc-tests demo\n{}",
            suite("one", &passing(&["a", "b"], 3)),
            suite("empty", &passing(&[], 4)),
            suite("two", &passing(&["c"], 0)),
            passing(
                &[
                    "src/lib.rs - foo (line 3)",
                    "src/lib.rs - bar (line 9) - compile"
                ],
                0
            ),
        );
        let total = "cargo test: 5 passed; 0 failed; 0 ignored; 7 filtered out (4 suites)\n";
        assert_eq!(check(&input), total);
        assert_eq!(tests(&input.replace('\n', "\r\n")).unwrap().0, total);
        assert_eq!(
            check(&passing(&["a"], 0)),
            "cargo test: 1 passed; 0 failed; 0 ignored; 0 filtered out (1 suite)\n"
        );
    }

    #[test]
    fn keeps_warnings_and_errors_around_folded_suites() {
        let warning = "warning: unused variable: `x`\n --> src/lib.rs:5:9\n  |\n5 |     let x = 3;\n  |         ^\n\n";
        let input = format!(
            "{warning}{BUILD}{}warning: late\n{}error: 1 target failed:\n    `--test gone`\n",
            suite("one", &passing(&["a"], 0)),
            suite("two", &passing(&["b"], 0)),
        );
        assert_eq!(
            check(&input),
            format!(
                "{warning}warning: late\nerror: 1 target failed:\n    `--test gone`\ncargo test: 2 passed; 0 failed; 0 ignored; 0 filtered out (2 suites)\n"
            )
        );
    }

    #[test]
    fn keeps_the_header_and_result_of_failing_and_ignored_suites() {
        let ignored = "\nrunning 2 tests\ntest d ... ok\ntest e ... ignored, slow\n\ntest result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.1s\n\n";
        let input = format!(
            "{}{}{RERUN}{}",
            suite("one", &passing(&["x", "y"], 0)),
            suite("broken", MIXED),
            suite("slow", ignored),
        );
        assert_eq!(
            check(&input),
            format!(
                "{}{RERUN}{}cargo test: 4 passed; 1 failed; 2 ignored; 0 filtered out (3 suites)\n",
                suite("broken", &MIXED.replace("test a ... ok\n", "")),
                suite("slow", &ignored.replace("test d ... ok\n", "")),
            )
        );
        let (short, count) = tests(&MIXED.repeat(2)).unwrap();
        assert_eq!(count, 2);
        assert_eq!(short, MIXED.replace("test a ... ok\n", "").repeat(2));
    }

    #[test]
    fn keeps_only_the_unverified_suite_as_is() {
        let good = passing(&["a", "b"], 0);
        for bad in [
            good.replace("test a ... ok\ntest b", "test a ... test b"),
            good.replace("test a ... ok", "test a ... hello\nok"),
            good.replace("2 passed", "3 passed"),
            good.replace("running 2", "running 3"),
            good.replace("0.01s", "0."),
            good.replace("test b ... ok", "test b ... FAILED"),
            MIXED.replace("FAILED. 1", "ok. 1"),
            MIXED.replace("ignored, slow", "unknown"),
            MIXED.replace("test a ...", "test warning: cache unavailable. test a ..."),
        ] {
            let bad = suite("bad", &bad);
            let input = format!(
                "{}{bad}{}",
                suite("one", &passing(&["x"], 0)),
                suite("two", &passing(&["y"], 0)),
            );
            assert_eq!(
                check(&input),
                format!("{}\n{}", bad.trim_end(), partial(2, 2))
            );
        }
    }

    #[test]
    fn the_last_line_of_a_failed_run_never_says_zero_failed() {
        let failed = suite(
            "zfail",
            "\nrunning 2 tests\ntest sp - should panic ... ok\ntest bad ... FAILED\n\nfailures:\n\n---- bad stdout ----\n\nthread 'bad' (7) panicked at tests/zfail.rs:2:18:\nassertion `left == right` failed\n  left: 1\n right: 2\n\n\nfailures:\n    bad\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\nerror: test failed, to rerun pass `--test zfail`\n",
        );
        let target = "error: 1 target failed:\n    `--test zfail`\n";
        let ok = suite("ok", &passing(&["one"], 0));
        let doc = format!(
            "   Doc-tests demo\n{}",
            passing(&["src/lib.rs - add (line 1)"], 0)
        );
        assert_eq!(
            check(&format!("{BUILD}{ok}{failed}{doc}{target}")),
            format!("{failed}{target}{}", partial(2, 2))
        );
        let counted = check(&format!("{failed}{}{ok}", suite("broken", MIXED)));
        assert!(
            counted
                .ends_with("; 2 verified suites: 2 passed; 1 failed; 1 ignored; 0 filtered out\n"),
            "{counted}"
        );
    }

    #[test]
    fn a_silent_suite_is_not_covered_by_the_next_one() {
        let silent = suite("silent", "");
        let input = format!("{silent}{}", suite("two", &passing(&["x"], 0)));
        assert_eq!(check(&input), format!("{silent}{}", partial(1, 1)));
    }

    #[test]
    fn suites_before_a_stray_row_are_neither_folded_nor_counted() {
        let start = format!(
            "{}test stray ... ok\n",
            suite("one", &passing(&["x", "y"], 0))
        );
        let input = format!("{start}{}", suite("two", &passing(&["z"], 0)));
        assert_eq!(check(&input), format!("{start}{}", partial(1, 1)));
    }

    #[test]
    fn verbose_commands_are_not_suites() {
        let build = "     Running `rustc --crate-name build_script_build --edition=2024 build.rs`\n     Running `/work/demo/target/debug/build/demo-0123456789abcdef/build-script-build`\n     Running `/bin/rustc --crate-name demo --edition=2024 src/lib.rs --test`\n";
        let one = format!(
            "     Running `/work/demo/target/debug/deps/one-0123456789abcdef`\n{}",
            passing(&["a"], 0)
        );
        let header = "   Doc-tests demo\n     Running `rustdoc --edition=2024 --crate-name demo --test src/lib.rs`\n";
        let doc = format!("{header}{}", passing(&["src/lib.rs - add (line 1)"], 0));
        let input = format!(
            "   Compiling demo v0.1.0 (/work/demo)\n{build}    Finished `test` profile [unoptimized + debuginfo] target(s) in 1.81s\n{one}{doc}"
        );
        assert_eq!(
            check(&input),
            format!(
                "{build}cargo test: 2 passed; 0 failed; 0 ignored; 0 filtered out (2 suites)\n"
            )
        );
        let silent =
            "     Running `/work/build-script-demo/target/debug/deps/one-0123456789abcdef`\n";
        for unfinished in [header, "   Doc-tests demo\n", silent] {
            assert_eq!(
                check(&format!("{unfinished}{doc}")),
                format!("{unfinished}{}", partial(1, 1))
            );
            assert_eq!(
                check(&format!("{one}{unfinished}")),
                format!("{unfinished}{}", partial(1, 1))
            );
        }
        let rustdoc = doc.split_once('\n').unwrap().1;
        assert!(check(&format!("{silent}{rustdoc}")).ends_with(&partial(1, 1)));
        let split = "   Doc-tests demo\n     Running tests/one.rs (target/debug/deps/one-0123456789abcdef)\n";
        assert!(check(&format!("{split}{}", passing(&["a"], 0))).ends_with(&partial(1, 1)));
    }

    #[test]
    fn cut_off_output_never_reads_as_a_complete_pass() {
        let first = suite("one", &passing(&["x"], 0));
        let second = suite("two", &passing(&["y", "z"], 0));
        let total = partial(1, 1);
        for end in "     Running t".len()..second.trim_end().len() {
            let input = format!("{first}{}", &second[..end]);
            let short = tests(&input).unwrap().0;
            assert!(short.starts_with(second[..end].trim_end()), "{short}");
            assert!(short.ends_with(&total), "{short}");
        }
        let tail = second.split_once("test y").unwrap().1;
        assert_eq!(
            check(&format!("ok\n{tail}{first}")),
            format!("ok\n{}\n{total}", tail.trim_end())
        );
        let killed = "error: test failed, to rerun pass `--test two`\n\nCaused by:\n  process didn't exit successfully: `two` (signal: 9, SIGKILL: kill)\n";
        let cut = "     Running tests/two.rs (target/debug/deps/two-0123456789abcdef)\n\nrunning 2 tests\ntest y ... ok\n";
        assert_eq!(
            check(&format!("{cut}{killed}{first}")),
            format!("{cut}{killed}{total}")
        );
    }

    #[test]
    fn output_without_a_verified_suite_is_left_alone() {
        for input in [
            "   Compiling demo v0.1.0 (/work/demo)\nerror[E0425]: cannot find value `x` in this scope\n --> src/lib.rs:1:1\n\nerror: could not compile `demo` (lib test) due to 1 previous error\n".to_owned(),
            BUILD.to_owned(),
            format!("{BUILD}{}", suite("cut", "\nrunning 1 test\n")),
            format!("{BUILD}{}", suite("custom", "all good\n")),
        ] {
            assert!(tests(&input).is_none(), "{input}");
        }
    }

    #[test]
    fn suites_quoted_in_a_failure_are_not_counted() {
        let quoted = suite("inner", &passing(&["a", "b"], 0));
        let outer = format!(
            "running 1 test\ntest c ... FAILED\n\nfailures:\n\n---- c stdout ----\n{quoted}\nfailures:\n    c\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s\n",
        );
        assert!(tests(&outer).is_none());
        let first = suite("one", &passing(&["x"], 0));
        assert!(tests(&format!("{first}{outer}")).is_none());
        assert_eq!(
            check(&format!("{outer}{first}")),
            format!("{outer}{}", partial(1, 1))
        );
        let stray = format!("{MIXED}test extra ... FAILED\n");
        assert!(tests(&stray).is_none());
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
}
