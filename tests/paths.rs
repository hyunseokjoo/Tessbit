//! The independent decoder is deliberately separate from the encoder.
mod common;
use tessbit::count_tokens;

fn compact(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    tessbit::filter(tessbit::Mode::Paths, input.as_bytes(), &mut out).unwrap();
    out
}

/// Space-separated tokens; `"..."` holds a token with spaces.
fn tokens(mut line: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    while !line.is_empty() {
        let (token, rest) = match line.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').expect("unterminated quote"),
            None => line.split_once(' ').unwrap_or((line, "")),
        };
        tokens.push(token);
        line = rest.strip_prefix(' ').unwrap_or(rest);
    }
    tokens
}

/// A `{a..b}` token is a run of names, expanded like the read-blocks marker.
fn names(token: &str) -> Vec<String> {
    let Some((_, range)) = token.split_once('{') else {
        return vec![token.to_string()];
    };
    let (a, b) = range.split_once('}').unwrap().0.split_once("..").unwrap();
    let count = b.parse::<i64>().unwrap() - a.parse::<i64>().unwrap() + 1;
    common::expand(&format!("… {count} lines: {token}\n"))
        .lines()
        .map(String::from)
        .collect()
}

fn restore(encoded: &[u8]) -> Vec<u8> {
    // Paths mode runs read-blocks after path factoring; undo that first.
    let text = common::expand(std::str::from_utf8(encoded).unwrap());
    let (header, body) = text.split_once('\n').unwrap();
    let root = tokens(header.strip_prefix("@paths/2").unwrap().trim_start())
        .first()
        .map_or("", |root| *root);
    let mut paths = Vec::new();
    for line in body.lines() {
        let tokens = tokens(line);
        let (directory, listed) = match tokens[0].ends_with('/') {
            true => (tokens[0], &tokens[1..]),
            false => ("", &tokens[..]),
        };
        assert!(!listed.is_empty());
        for token in listed {
            for name in names(token) {
                paths.push(format!("{root}{directory}{name}"));
            }
        }
    }
    let mut restored = paths.join("\n");
    if text.ends_with('\n') {
        restored.push('\n');
    }
    restored.into_bytes()
}

fn round_trip(input: &str) -> String {
    let output = compact(input);
    assert_ne!(
        output,
        input.as_bytes(),
        "fixture must exercise compression"
    );
    assert_eq!(restore(&output), input.as_bytes());
    assert!(
        count_tokens(std::str::from_utf8(&output).unwrap()).unwrap() < count_tokens(input).unwrap()
    );
    String::from_utf8(output).unwrap()
}

#[test]
fn paths_find_40_complete_round_trip_and_o200k_measurement() {
    // Exact synthetic find case in #93 benchmarks/corpus.py, without loading
    // any other corpus or user material. Never skip a path for token savings.
    let parent = "packages/editor/src/preferences/panels/";
    let input = (0..40)
        .map(|n| format!("{parent}shortcut_{n:02}.rs\n"))
        .collect::<String>();
    let output = round_trip(&input);
    let before = count_tokens(&input).unwrap();
    let after = count_tokens(&output).unwrap();
    assert_eq!(
        output,
        "@paths/2 packages/editor/src/preferences/panels/\n\
         shortcut_00.rs shortcut_{01..38}.rs shortcut_39.rs\n"
    );
    for required in ["panels", "shortcut_00.rs", "shortcut_39.rs"] {
        assert!(output.contains(required));
    }
    assert_eq!(before, 520);
    println!(
        "o200k_base input={before} output={after} saved={} target=250 target_met={}",
        before - after,
        before - after >= 250
    );
    println!(
        "FULL INPUT ({} bytes):\n{input}FULL OUTPUT ({} bytes):\n{output}",
        input.len(),
        output.len()
    );
}

#[test]
fn paths_nested_relative_absolute_duplicates_and_reappearing_directories() {
    for final_newline in [false, true] {
        let a = "./packages/editor/src/preferences/panels/";
        let b = "/packages/editor/src/preferences/other/";
        let c = "../packages/editor/src/preferences/panels/nested/";
        let entries = [
            format!("{a}same.rs"),
            format!("{a}same.rs"),
            format!("{b}same.rs"),
            format!("{b}other.rs"),
            format!("{c}child.rs"),
            format!("{c}child 2.rs"),
            format!("{a}last.rs"),
            format!("{a}끝 파일.rs"),
        ];
        let input = entries.join("\n") + if final_newline { "\n" } else { "" };
        let output = round_trip(&input);
        assert_eq!(output.matches(&format!("{a} ")).count(), 2);
        assert_eq!(output.matches("same.rs").count(), 3);
        assert_eq!(output.ends_with('\n'), final_newline);
    }
}

#[test]
fn paths_spaces_unicode_and_literal_singletons_keep_exact_bytes() {
    for final_newline in [false, true] {
        let input = [
            "프로젝트/긴 디렉터리 이름/하위 폴더/ 첫 파일.rs",
            "프로젝트/긴 디렉터리 이름/하위 폴더/끝 파일.rs ",
            "single/keep.rs",
            "프로젝트/긴 디렉터리 이름/하위 폴더/🙂.rs",
            "프로젝트/긴 디렉터리 이름/하위 폴더/e\u{301}.rs",
            "last/singleton.rs",
        ]
        .join("\n")
            + if final_newline { "\n" } else { "" };
        round_trip(&input);
    }
}

#[test]
fn paths_nul_ansi_ls_ambiguous_and_no_gain_pass_byte_for_byte() {
    for input in [
        "packages/editor/a\0packages/editor/b\0",
        "\u{1b}[31mpackages/editor/a\u{1b}[0m\npackages/editor/b\n",
        "total 8\n-rw-r--r-- 1 user group 12 Dec 18 packages/editor/a\n",
        "-rw-r--r-- 1 user group 12 Dec 18 packages/editor/a\n-rw-r--r-- 1 user group 12 Dec 18 packages/editor/b\n",
        "packages/editor/a\nnot a path\npackages/editor/b\n",
        "packages/editor/a\n\npackages/editor/b\n",
        "packages/editor/a\r\npackages/editor/b\r\n",
        "packages/editor/{a}\npackages/editor/b\n",
        "packages/editor/a:42:match\npackages/editor/b:43:match\n",
        "packages/editor/\npackages/editor/other/\n",
        "a/b\na/c\n",
        "file.rs\nother.rs\n",
        "",
        "a/b",
        "a/b\n",
    ] {
        assert_eq!(compact(input), input.as_bytes(), "{input:?}");
    }
}

#[test]
fn paths_generated_order_and_endings_round_trip() {
    for length in [2, 3, 9, 40, 121] {
        for final_newline in [false, true] {
            let mut input = (0..length)
                .map(|index| {
                    format!(
                        "/long/project/packages/editor/preferences/deeply/nested/application/components/group_{}/name_{}.rs",
                        (index / 3) % 3,
                        index % 5
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            if final_newline {
                input.push('\n');
            }
            round_trip(&input);
        }
    }
}

#[test]
fn paths_byte_savings_without_token_savings_pass_through() {
    let input = "abcdefghij/x\nabcdefghij/y";
    let candidate = "@paths/2 abcdefghij/\nx y";
    assert!(candidate.len() < input.len());
    assert!(count_tokens(candidate).unwrap() >= count_tokens(input).unwrap());
    assert_eq!(compact(input), input.as_bytes());
}

#[test]
fn paths_root_and_dot_segments_are_literal() {
    let input = [
        "/root-a.rs",
        "/root-b.rs",
        "./long/project/packages/editor/../preferences/./first.rs",
        "./long/project/packages/editor/../preferences/./second.rs",
        "./long/project/packages/editor/../preferences/./third.rs",
        "./long/project/packages/editor/../preferences/./fourth.rs",
        "./long/project/packages/editor/../preferences/./fifth.rs",
    ]
    .join("\n");
    let output = round_trip(&input);
    assert!(output.contains("\n/ root-a.rs root-b.rs\n"));
    assert!(output.contains("editor/../preferences/./ first.rs second.rs"));
}

// Real repository listings: root files and `find` directory entries have no
// slash. They stay literal; the directory runs between them still group.
#[test]
fn paths_real_listings_with_root_files_and_directory_entries() {
    let ls_files = ".github/workflows/ci.yml\n.gitignore\nCargo.lock\nCargo.toml\nGATEWAY.md\nREADME.md\n\
        assets/o200k_base.ranks\nbenches/filters.rs\nbenchmarks/README.md\nbenchmarks/RESULTS.md\n\
        benchmarks/candidate.py\nbenchmarks/compare.py\nbenchmarks/corpus.py\nbenchmarks/dogfood.py\n\
        benchmarks/reference.json\nbenchmarks/test_benchmark.py\nbenchmarks/test_candidate.py\n\
        benchmarks/test_reference.py\nbenchmarks/usage.py\ndocs/stats-json.md\nexamples/filter_eval.rs\n\
        examples/replay_counts.rs\nexamples/task_cost_eval.md\nexamples/task_cost_eval.rs\npyproject.toml\n\
        rust-toolchain.toml\nsrc/bits/engine.rs\nsrc/bits/json.rs\nsrc/bits/logs.rs\nsrc/bits/matches.rs\n\
        src/bits/mod.rs\nsrc/bits/paths.rs\nsrc/bits/spool.rs\n";
    let output = round_trip(ls_files);
    assert!(output.contains("\n.gitignore Cargo.lock Cargo.toml GATEWAY.md README.md\n"));
    assert!(output.contains("\nbenchmarks/ README.md RESULTS.md "));
    let find = "src\nsrc/display.rs\nsrc/tokens.rs\nsrc/lib.rs\nsrc/summarize\nsrc/store.rs\nsrc/gateway.rs\n\
        src/metrics.rs\nsrc/bits\nsrc/main.rs\nsrc/cli.rs\n.\n";
    let output = round_trip(find);
    assert!(output.starts_with("@paths/2\nsrc\nsrc/ display.rs tokens.rs lib.rs summarize "));
    assert!(output.ends_with(" cli.rs\n.\n"));
}
