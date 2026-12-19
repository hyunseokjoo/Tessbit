use tessbit::count_tokens;

fn compact(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    tessbit::filter(tessbit::Mode::Matches, input.as_bytes(), &mut out).unwrap();
    out
}

// Independent decoder: headers contain no colon, records start with the exact
// original line number. Never sort or deduplicate records during reconstruction.
fn restore_matches(compact: &[u8]) -> Vec<u8> {
    let text = std::str::from_utf8(compact).unwrap();
    if text.lines().next().is_none_or(|line| line.contains(':')) {
        return compact.to_vec();
    }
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
        for number in 21..39 {
            assert_eq!(
                output
                    .matches(&format!("{number}:    validate({number})?;"))
                    .count(),
                2
            );
        }
        for number in [21, 29, 38] {
            assert_eq!(
                output
                    .matches(&format!("{number}:    validate({number})?;"))
                    .count(),
                2
            );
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
            let output = compact(&input);
            assert_eq!(output, input.as_bytes(), "{invalid:?}");
            assert_eq!(output, input.as_bytes());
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
    let text = std::str::from_utf8(compact).unwrap();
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
        assert_eq!(compact(&input), input.as_bytes(), "{input}");
    }
}
