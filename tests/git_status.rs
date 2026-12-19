mod common;

use tessbit::{Mode, count_tokens};

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::GitStatus, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

const WORDS: [(&str, char); 4] = [
    ("new file", 'A'),
    ("modified", 'M'),
    ("deleted", 'D'),
    ("typechange", 'T'),
];

/// (area, status word, path) for every entry of long-format input.
fn original(input: &str) -> Vec<(String, String, String)> {
    let mut area = "";
    let mut entries = Vec::new();
    for line in input.lines() {
        match line {
            "Changes to be committed:" => area = "staged",
            "Changes not staged for commit:" => area = "unstaged",
            "Untracked files:" => area = "untracked",
            _ => {}
        }
        let Some(entry) = line.strip_prefix('\t') else {
            continue;
        };
        let (word, path) = match entry.split_once(": ") {
            Some((word, path)) if area != "untracked" => (word, path.trim_start()),
            _ => ("", entry),
        };
        entries.push((area.into(), word.into(), path.into()));
    }
    entries
}

/// Independent decoder: `XY path` or `XY dir/ name name` lines back to
/// (area, status word, path). Returns the `##` header too.
fn restore(output: &str) -> (String, Vec<(String, String, String)>) {
    let mut header = String::new();
    let mut entries = Vec::new();
    for line in output.lines() {
        if let Some(branch) = line.strip_prefix("## ") {
            header = branch.into();
            continue;
        }
        let (code, rest) = line.split_at(2);
        let tokens = common::tokens(rest.strip_prefix(' ').unwrap());
        let paths: Vec<String> = match tokens[..] {
            [dir, ref names @ ..] if dir.ends_with('/') && !names.is_empty() => names
                .iter()
                .flat_map(|token| common::names(token))
                .map(|name| format!("{dir}{name}"))
                .collect(),
            [path] => vec![path.into()],
            _ => panic!("bad line {line:?}"),
        };
        let word = |letter| WORDS.iter().find(|(_, l)| *l == letter).unwrap().0;
        let (x, y) = (code.chars().next().unwrap(), code.chars().nth(1).unwrap());
        let (area, word) = match (x, y) {
            ('?', '?') => ("untracked", ""),
            (' ', y) => ("unstaged", word(y)),
            (x, ' ') => ("staged", word(x)),
            _ => panic!("bad code {code:?}"),
        };
        for path in paths {
            entries.push((area.into(), word.into(), path));
        }
    }
    (header, entries)
}

#[test]
fn benchmark_status_keeps_every_path_and_state() {
    let panels = "packages/editor/src/preferences/panels/";
    let input = format!(
        "On branch develop\nChanges not staged for commit:\n{}\tdeleted:    src/legacy.rs\n\n\
         Untracked files:\n\tsrc/new.rs\n",
        (0..14)
            .map(|i| format!("\tmodified:   {panels}shortcut_{i:02}.rs\n"))
            .collect::<String>()
    );
    let out = filter(&input);
    assert_eq!(
        out,
        format!(
            "## develop\n M {panels} shortcut_00.rs shortcut_{{01..12}}.rs shortcut_13.rs\n\
             \x20D src/legacy.rs\n?? src/new.rs\n"
        )
    );
    assert_eq!(restore(&out), ("develop".into(), original(&input)));
    let (before, after) = (count_tokens(&input).unwrap(), count_tokens(&out).unwrap());
    assert!(before - after >= 200, "{before} -> {after}");
}

#[test]
fn real_status_with_hints_both_areas_spaces_and_tracking() {
    let input = "On branch feat/x\n\
        Your branch and 'origin/feat/x' have diverged,\n\
        and have 1 and 2 different commits each, respectively.\n\
        \x20 (use \"git pull\" if you want to integrate the remote branch with yours)\n\
        \n\
        Changes to be committed:\n\
        \x20 (use \"git restore --staged <file>...\" to unstage)\n\
        \tmodified:   src/bits/mod.rs\n\
        \tnew file:   src/bits/git_status.rs\n\
        \tnew file:   src/bits/read_blocks.rs\n\
        \ttypechange: run.sh\n\
        \n\
        Changes not staged for commit:\n\
        \x20 (use \"git add <file>...\" to update what will be committed)\n\
        \x20 (use \"git restore <file>...\" to discard changes in working directory)\n\
        \tmodified:   src/bits/mod.rs\n\
        \tmodified:   docs/my notes.md\n\
        \tmodified:   docs/한글 메모.md\n\
        \tmodified:   my dir/a.md\n\
        \tdeleted:    README.md\n\
        \n\
        Untracked files:\n\
        \x20 (use \"git add <file>...\" to include in what will be committed)\n\
        \ttests/git_status.rs\n\
        \ttests/common/\n\
        \n\
        no changes added to commit (use \"git add\" and/or \"git commit -a\")\n";
    let out = filter(input);
    assert_eq!(
        out,
        "## feat/x...origin/feat/x [ahead 1, behind 2]\n\
         M  src/bits/mod.rs\n\
         A  src/bits/ git_status.rs read_blocks.rs\n\
         T  run.sh\n\
         \x20M src/bits/mod.rs\n\
         \x20M docs/ \"my notes.md\" \"한글 메모.md\"\n\
         \x20M \"my dir/a.md\"\n\
         \x20D README.md\n\
         ?? tests/git_status.rs\n\
         ?? tests/common/\n"
    );
    assert_eq!(
        restore(&out),
        (
            "feat/x...origin/feat/x [ahead 1, behind 2]".into(),
            original(input)
        )
    );
}

#[test]
fn tracking_sentences_become_the_short_header() {
    let entry = "Changes not staged for commit:\n\tmodified:   src/a.rs\n";
    for (tracking, header) in [
        ("", "## main"),
        (
            "Your branch is up to date with 'origin/main'.\n",
            "## main...origin/main",
        ),
        (
            "Your branch is ahead of 'origin/main' by 3 commits.\n  (use \"git push\" to publish your local commits)\n",
            "## main...origin/main [ahead 3]",
        ),
        (
            "Your branch is behind 'up/main' by 1 commit, and can be fast-forwarded.\n  (use \"git pull\" to update your local branch)\n",
            "## main...up/main [behind 1]",
        ),
        (
            "Your branch is based on 'origin/main', but the upstream is gone.\n  (use \"git branch --unset-upstream\" to fixup)\n",
            "## main...origin/main [gone]",
        ),
    ] {
        let input = format!("On branch main\n{tracking}\n{entry}");
        assert_eq!(
            filter(&input),
            format!("{header}\n M src/a.rs\n"),
            "{input:?}"
        );
    }
    let clean = "On branch main\nYour branch is up to date with 'origin/main'.\n\n\
                 nothing to commit, working tree clean\n";
    assert_eq!(
        filter(clean),
        "## main...origin/main\nnothing to commit, working tree clean\n"
    );
}

#[test]
fn unsupported_status_shapes_pass_through() {
    let entries = "\tmodified:   src/a.rs\n\tmodified:   src/b.rs\n";
    for input in [
        // conflicts and renames
        format!("On branch x\nUnmerged paths:\n\tboth modified:   src/a.rs\n{entries}"),
        format!(
            "On branch x\nChanges to be committed:\n\trenamed:    src/a.rs -> src/c.rs\n{entries}"
        ),
        // short, porcelain and -z formats
        " M src/a.rs\n M src/b.rs\n?? src/c.rs\n".to_owned(),
        "## develop\n M src/a.rs\0 M src/b.rs\0".to_owned(),
        // another locale
        format!("현재 브랜치 develop\n커밋하도록 정하지 않은 변경 사항:\n{entries}"),
        // unknown tracking sentence
        format!(
            "On branch x\nYour branch is somewhere else.\nChanges not staged for commit:\n{entries}"
        ),
        // quoted and brace paths
        format!(
            "On branch x\nChanges not staged for commit:\n{entries}\tmodified:   \"src/\\tab.rs\"\n"
        ),
        format!(
            "On branch x\nChanges not staged for commit:\n\tmodified:   src/{{a}}.rs\n{entries}"
        ),
        // submodule suffixes and --column layout
        format!(
            "On branch x\nChanges not staged for commit:\n{entries}\tmodified:   sm (new commits)\n"
        ),
        "On branch x\nUntracked files:\n\taa  bb  gen/new\n".to_owned(),
        "On branch x\nUntracked files:\n\taa bb\n".to_owned(),
        // a parenthesized line that is not a git hint
        format!("On branch x\nChanges not staged for commit:\n  (note)\n{entries}"),
        // entries outside a section, CRLF, no final newline
        format!("On branch x\n{entries}"),
        format!("On branch x\r\nChanges not staged for commit:\r\n{entries}"),
        format!(
            "On branch x\nChanges not staged for commit:\n{}",
            entries.trim_end()
        ),
    ] {
        assert_eq!(filter(&input), input, "{input:?}");
    }
}
