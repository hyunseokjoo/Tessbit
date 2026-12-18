// Exercise the actual standalone Bit before its shared registry is connected.
#[path = "../src/bits/matches.rs"]
mod matches;
#[path = "../src/tokens.rs"]
mod tokens;
pub use tokens::{TOKENIZER, TOKENIZER_VERSION, count_tokens};

use std::borrow::Cow;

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
        let output = matches::compact(&input);
        assert!(matches!(output, Cow::Owned(_)));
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
            let output = matches::compact(&input);
            assert!(matches!(output, Cow::Owned(_)));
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
        "--\n",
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
            let output = matches::compact(&input);
            assert!(matches!(output, Cow::Borrowed(_)), "{invalid:?}");
            assert_eq!(output.as_ref(), input.as_bytes());
        }
    }
    for input in ["", "a:1:x", "a:1:x\n"] {
        assert_eq!(matches::compact(input).as_ref(), input.as_bytes());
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
    let output = matches::compact(&input);
    assert!(matches!(output, Cow::Borrowed(_)));
    assert_eq!(output.as_ref(), input.as_bytes());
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
    let output = matches::compact(&input);
    assert!(matches!(output, Cow::Owned(_)));
    assert_eq!(restore_matches(&output), input.as_bytes());
    assert_eq!(
        matches::compact(std::str::from_utf8(&output).unwrap()),
        output
    );
}

#[test]
fn matches_unmeasurable_token_span_keeps_whole_input() {
    let path = "packages/editor/src/preferences/shortcuts.rs";
    let body = "!".repeat(65_537);
    let input = format!("{path}:1:{body}\n{path}:2:{body}\n");
    let output = matches::compact(&input);
    assert!(matches!(output, Cow::Borrowed(_)));
    assert_eq!(output.as_ref(), input.as_bytes());
}
