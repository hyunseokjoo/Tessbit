mod common;
use tessbit::count_tokens;

fn compact(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    tessbit::filter(tessbit::Mode::Matches, input.as_bytes(), &mut out).unwrap();
    out
}

/// Matches left `input` alone; matches mode then runs read-blocks, which may
/// only add `… N lines:` markers that expand back to the input.
fn passed_through(input: &str) -> bool {
    let output = compact(input);
    let text = String::from_utf8(output).unwrap();
    common::expand(&text) == input
        && text
            .split_inclusive('\n')
            .all(|line| line.starts_with("… ") || input.contains(line))
}

// Independent decoder: headers contain no colon, records start with the exact
// original line number. Never sort or deduplicate records during reconstruction.
/// Independent decoder step: `a-b:` / `a-b-` headers back to one
/// `N:body` / `N-body` remainder per following line.
fn expand_ranges(text: &str) -> String {
    // Matches mode runs read-blocks last; undo that first.
    let text = &common::expand(text);
    let mut out = String::new();
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let header = line.strip_suffix('\n').and_then(|head| {
            let sep = head.chars().last().filter(|c| matches!(c, ':' | '-'))?;
            let (a, b) = head[..head.len() - 1].split_once('-')?;
            Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?, sep))
        });
        match header {
            Some((a, b, sep)) => {
                assert!(b >= a + 2, "{line:?}");
                for n in a..=b {
                    out.push_str(&format!("{n}{sep}"));
                    out.push_str(lines.next().expect("range body"));
                }
            }
            None => out.push_str(line),
        }
    }
    out
}

fn restore_matches(compact: &[u8]) -> Vec<u8> {
    let text = std::str::from_utf8(compact).unwrap();
    if text.lines().next().is_none_or(|line| line.contains(':')) {
        return compact.to_vec();
    }
    let text = &expand_ranges(text);
    let mut path = "";
    let mut restored = String::new();
    for line in text.split_inclusive('\n') {
        if let Some((number, _)) = line.split_once(':') {
            assert!(!path.is_empty());
            assert!(!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
            restored.push_str(path);
            restored.push(':');
            restored.push_str(line);
        } else {
            path = line.strip_suffix('\n').expect("header has an LF");
        }
    }
    restored.into_bytes()
}

fn fixture_matches() -> String {
    let mut text = String::new();
    for path in [
        "packages/editor/src/preferences/shortcuts.rs",
        "packages/editor/src/preferences/layout.rs",
    ] {
        for number in 21..39 {
            text.push_str(&format!("{path}:{number}:    validate({number})?;\n"));
        }
    }
    text
}

#[test]
fn matches_two_files_all_eighteen_records_restore_independently() {
    for trailing_newline in [true, false] {
        let mut input = fixture_matches();
        if !trailing_newline {
            input.pop();
        }
        let output = compact(&input);
        assert_ne!(output, input.as_bytes());
        assert_eq!(restore_matches(&output), input.as_bytes());
        let output = std::str::from_utf8(&output).unwrap();
        for path in ["shortcuts.rs", "layout.rs"] {
            assert_eq!(output.matches(path).count(), 1);
        }
        assert_eq!(output.matches("\n21-38:\n").count(), 2, "{output}");
        // Read-blocks folds the counted bodies of each file into one marker
        // (one line shorter at the end when the final LF is missing).
        assert_eq!(output.matches("\n… ").count(), 2, "{output}");
        assert!(output.contains("\n… 16 lines:     validate({22..37})?;\n"));
        let expanded = common::expand(output);
        for number in 21..39 {
            let body = format!("\n    validate({number})?;");
            assert_eq!(expanded.matches(&body).count(), 2);
        }
        assert_eq!(output.ends_with('\n'), trailing_newline);
        assert!(count_tokens(output).unwrap() < count_tokens(&input).unwrap());
    }
}

#[test]
fn matches_reappearing_paths_duplicates_korean_colons_and_endings() {
    for ending in ["\n", "\r\n"] {
        for trailing_newline in [true, false] {
            let a = "packages/편집기/설정/단축키.rs";
            let b = "packages/편집기/설정/배치.rs";
            let mut input = String::new();
            for path in [a, b, a] {
                for (number, body) in [
                    ("00021", "\t  한글: 첫째  "),
                    ("29", "    본문: 콜론:: 유지"),
                    ("29", "    본문: 콜론:: 유지"),
                    ("38", "    마지막: 보존"),
                ] {
                    input.push_str(&format!("{path}:{number}:{body}{ending}"));
                }
            }
            if !trailing_newline {
                input.truncate(input.len() - ending.len());
            }
            let output = compact(&input);
            assert_ne!(output, input.as_bytes());
            assert_eq!(restore_matches(&output), input.as_bytes());
            let text = std::str::from_utf8(&output).unwrap();
            assert_eq!(text.matches(a).count(), 2);
            assert_eq!(text.matches(b).count(), 1);
            assert_eq!(text.matches("29:    본문: 콜론:: 유지").count(), 6);
        }
    }
}

#[test]
fn matches_ansi_context_binary_ambiguous_truncated_and_short_pass_through() {
    let prefix = fixture_matches();
    for invalid in [
        "\x1b[31msrc/a.rs\x1b[0m:1:body\n",
        "src/a.rs:1:\x1b[31mbody\x1b[0m\n",
        "src/a.rs-2-context\n",
        "Binary file src/a.rs matches\n",
        "src/a.rs:2:binary\0body\n",
        "src/a:part.rs:2:body\n",
        "src/a.rs:2:7:body\n",
        "src/a.rs:2:body:7:ambiguous\n",
        "src/a.rs:2",
        "src/a.rs:",
        "src/a.rs:not-a-number:body\n",
        ":2:body\n",
        "src/a.rs:2:body\rbroken\n",
    ] {
        for input in [invalid.to_owned(), format!("{prefix}{invalid}")] {
            assert!(passed_through(&input), "{invalid:?}");
        }
    }
    for input in ["", "a:1:x", "a:1:x\n"] {
        assert_eq!(compact(input), input.as_bytes());
    }
}

#[test]
fn matches_global_token_guard_retains_original_even_when_bytes_shrink() {
    // This punctuation-bearing path has a cheaper colon suffix than LF in
    // o200k_base. Singleton headers outweigh the small adjacent `a` run's gain.
    let path = "+,6d# lmb|;fj8 i#e?(";
    let input = format!("{path}:1:x\na:1:x\n{path}:1:x\na:1:x\n{path}:1:x\na:1:x\na:2:y\n");
    let candidate = format!("{path}\n1:x\na\n1:x\n{path}\n1:x\na\n1:x\n{path}\n1:x\na\n1:x\n2:y\n");
    assert!(candidate.len() < input.len());
    assert!(count_tokens(&candidate).unwrap() > count_tokens(&input).unwrap());
    let output = compact(&input);
    assert_eq!(output, input.as_bytes());
    assert_eq!(output, input.as_bytes());
}

#[test]
fn matches_mixed_endings_empty_bodies_and_many_records_restore_every_byte() {
    let path = "packages/editor/src/preferences/shortcuts.rs";
    let mut input = String::new();
    for number in 1..=128 {
        let ending = if number % 2 == 0 { "\r\n" } else { "\n" };
        input.push_str(&format!("{path}:{number}:  body: value{ending}"));
    }
    input.push_str(&format!("{path}:000129:"));
    let output = compact(&input);
    assert_ne!(output, input.as_bytes());
    assert_eq!(restore_matches(&output), input.as_bytes());
    assert_eq!(compact(std::str::from_utf8(&output).unwrap()), output);
}

#[test]
fn matches_unmeasurable_token_span_keeps_whole_input() {
    let path = "packages/editor/src/preferences/shortcuts.rs";
    let body = "!".repeat(65_537);
    let input = format!("{path}:1:{body}\n{path}:2:{body}\n");
    let output = compact(&input);
    assert_eq!(output, input.as_bytes());
    assert_eq!(output, input.as_bytes());
}

// Independent decoder for every record form: `N:` match, `N-` context,
// `:` unnumbered, `--` separator; anything else is a path header.
fn restore_any(compact: &[u8]) -> String {
    let text = &expand_ranges(std::str::from_utf8(compact).unwrap());
    let mut path = "";
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let after = &line[digits..];
        if matches!(line, "--\n" | "--") {
            out.push_str(line);
        } else if line.starts_with(':') {
            out.push_str(path);
            out.push_str(line);
        } else if digits > 0 && (after.starts_with(':') || after.starts_with('-')) {
            out.push_str(path);
            out.push_str(&after[..1]);
            out.push_str(line);
        } else {
            path = line.strip_suffix('\n').expect("header has an LF");
        }
    }
    out
}

#[test]
fn matches_context_lines_and_separators_factor_and_restore() {
    let a = "lib/features/device/vendors/zoll/zoll_gateway.dart";
    let b = "test/domains/device/architecture/device_module_dependency_test.dart";
    let mut input = String::new();
    for (path, hit) in [(a, 110), (a, 212), (b, 26)] {
        if !input.is_empty() {
            input.push_str("--\n");
        }
        input.push_str(&format!("{path}-{}-  // before\n", hit - 1));
        input.push_str(&format!(
            "{path}:{hit}:  bool get isSyncingNow => _s.loading;\n"
        ));
        input.push_str(&format!("{path}-{}-  }}\n", hit + 1));
    }
    let output = compact(&input);
    let text = std::str::from_utf8(&output).unwrap();
    assert_eq!(restore_any(&output), input);
    assert_eq!(text.matches(a).count(), 1, "{text}");
    assert!(
        text.starts_with(&format!("{a}\n109-  // before\n110:  bool")),
        "{text}"
    );
    assert!(text.contains("--\n211-  // before\n"), "{text}");
}

#[test]
fn matches_unnumbered_paths_factor_and_restore() {
    let a = "origin/zoll:lib/core/languages.dart";
    let b = "lib/domains/auth/data/user_api_account_gateway.dart";
    let mut input = String::new();
    for path in [b, b, b, "lib/main.dart", b] {
        input.push_str(&format!("{path}:      locale: value.languageCode,\n"));
    }
    let output = compact(&input);
    assert_ne!(output, input.as_bytes());
    assert_eq!(restore_any(&output), input);
    let text = std::str::from_utf8(&output).unwrap();
    assert!(
        text.starts_with(&format!("{b}\n:      locale: value")),
        "{text}"
    );
    // `git grep REV` output has a colon in its path prefix: the first colon
    // splits, which still restores exactly.
    let rev: String = (0..4).map(|_| format!("{a}:  setLocale();\n")).collect();
    assert_eq!(restore_any(&compact(&rev)), rev);
}

#[test]
fn matches_ambiguous_context_headers_and_plain_text_pass_through() {
    let hits: String = (1..=6)
        .map(|n| format!("src/a:{n}:    hit({n});\n"))
        .collect();
    let near: String = (1..=6)
        .map(|n| format!("src/a-1-b.rs:{n}:    x;\n"))
        .collect();
    let numeric: String = (1..=6)
        .map(|n| format!("12-notes.md:{n}:    x;\n"))
        .collect();
    let yaml: String = (1..=6).map(|n| format!("name: value {n}\n")).collect();
    let spaced: String = (1..=6)
        .map(|n| format!("my dir/a.rs:    x {n};\n"))
        .collect();
    for input in [
        // `src/a-1-b.rs:N:` also reads as context line 1 of `src/a`.
        format!("{hits}{near}"),
        // A header `12-notes.md` would read as context line 12.
        numeric,
        // No path-like prefix.
        yaml,
        // Whitespace in an unnumbered path.
        spaced,
        // A context line for no matched path.
        format!("{hits}src/b.rs-7-    other();\n"),
    ] {
        assert!(passed_through(&input), "{input}");
    }
}

#[test]
fn matches_counted_runs_fold_only_within_one_path_and_separator() {
    let a = "src/editor/shortcuts.rs";
    let b = "src/editor/layout.rs";
    let mut input = String::new();
    // A run of 4 matches, a gap, a lone match, then a context run mixed
    // with a match line (the separator changes).
    for n in 10..14 {
        input += &format!("{a}:{n}:    check({n})?;\n");
    }
    input += &format!("{a}:20:    lone();\n");
    for n in 30..33 {
        input += &format!("{a}-{n}-    // note {n}\n");
    }
    input += &format!("{a}:33:    hit();\n{a}-34-    after();\n--\n");
    // The next file continues the numbering; it must not join the run.
    for n in 35..38 {
        input += &format!("{b}:{n}:    set({n});\n");
    }
    let output = compact(&input);
    let text = std::str::from_utf8(&output).unwrap();
    assert_eq!(restore_any(&output), input);
    assert!(
        text.contains(&format!("{a}\n10-13:\n    check(10)?;\n")),
        "{text}"
    );
    assert!(
        text.contains("\n20:    lone();\n30-32-\n    // note 30\n"),
        "{text}"
    );
    assert!(
        text.contains("\n33:    hit();\n34-    after();\n--\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!("\n{b}\n35-37:\n    set(35);\n")),
        "{text}"
    );

    // A body starting with `12:30` reads as `--column` output, and a context
    // line that already reads as a range header would decode as one: both
    // keep the whole input.
    let column = format!("{input}{a}:40:12:30 meeting\n");
    assert_eq!(compact(&column), column.as_bytes());
    let collision = format!("{a}:1:x\n{a}:2:y\n{a}:3:z\n{a}-4-5:\n");
    assert_eq!(compact(&collision), collision.as_bytes());
}

#[test]
fn matches_line_numbers_at_the_u64_limit_never_wrap() {
    let max = u64::MAX;
    for input in [
        format!("a.rs:{}:x\na.rs:{}:y\na.rs:3:z\n", max - 1, max),
        format!(
            "a.rs:{}:x\na.rs:{}:y\na.rs:{max}:z\na.rs:0:w\n",
            max - 2,
            max - 1
        ),
        // One past u64::MAX is not a number this filter folds.
        format!("a.rs:{max}:x\na.rs:18446744073709551616:y\na.rs:18446744073709551617:z\n"),
    ] {
        let output = compact(&input);
        assert_eq!(restore_any(&output), input, "{input:?}");
        let text = std::str::from_utf8(&output).unwrap();
        assert!(!text.contains("-0:"), "{text}");
    }
    let run = format!(
        "a.rs:{}:x\na.rs:{}:y\na.rs:{max}:z\na.rs:0:w\n",
        max - 2,
        max - 1
    );
    let text = String::from_utf8(compact(&run)).unwrap();
    assert!(
        text.contains(&format!("\n{}-{max}:\nx\ny\nz\n0:w\n", max - 2)),
        "{text}"
    );
}
