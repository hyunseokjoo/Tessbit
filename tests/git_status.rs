mod common;

use tessbit::{Mode, count_tokens};

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::GitStatus, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// Independent decoder: expand brace ranges, then every `\t<status>dir/{`
/// block back to one `\t<status>dir/name` line per basename.
fn restore(output: &str) -> String {
    let text = common::expand(output);
    let mut lines = text.split_inclusive('\n');
    let mut restored = String::new();
    while let Some(line) = lines.next() {
        match line.strip_suffix("{\n").filter(|_| line.starts_with('\t')) {
            Some(prefix) => {
                let mut names = 0;
                for name in lines.by_ref() {
                    if name == "}\n" {
                        break;
                    }
                    restored.push_str(prefix);
                    restored.push_str(name);
                    names += 1;
                }
                assert!(names >= 2, "{output}");
            }
            None => restored.push_str(line),
        }
    }
    restored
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
            "On branch develop\nChanges not staged for commit:\n\tmodified:   {panels}{{\n\
             shortcut_00.rs\n… 12 lines: shortcut_{{01..12}}.rs\nshortcut_13.rs\n}}\n\
             \tdeleted:    src/legacy.rs\n\nUntracked files:\n\tsrc/new.rs\n"
        )
    );
    assert_eq!(restore(&out), input);
    let (before, after) = (count_tokens(&input).unwrap(), count_tokens(&out).unwrap());
    assert!(before - after >= 150, "{before} -> {after}");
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
        \n\
        Changes not staged for commit:\n\
        \x20 (use \"git add <file>...\" to update what will be committed)\n\
        \x20 (use \"git restore <file>...\" to discard changes in working directory)\n\
        \tmodified:   src/bits/mod.rs\n\
        \tmodified:   docs/my notes.md\n\
        \tmodified:   docs/한글 메모.md\n\
        \tdeleted:    README.md\n\
        \n\
        Untracked files:\n\
        \x20 (use \"git add <file>...\" to include in what will be committed)\n\
        \ttests/git_status.rs\n\
        \ttests/common/\n\
        \n\
        no changes added to commit (use \"git add\" and/or \"git commit -a\")\n";
    let out = filter(input);
    assert_ne!(out, input);
    assert_eq!(restore(&out), input);
    // The same file stays visible in both areas; statuses never merge.
    assert!(out.contains("\tmodified:   src/bits/mod.rs\n\tnew file:   src/bits/{\ngit_status.rs\nread_blocks.rs\n}\n"), "{out}");
    assert!(
        out.contains("\tmodified:   docs/{\nmy notes.md\n한글 메모.md\n}\n"),
        "{out}"
    );
    assert!(
        out.contains("\ttests/git_status.rs\n\ttests/common/\n"),
        "{out}"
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
        // quoted and brace paths
        format!(
            "On branch x\nChanges not staged for commit:\n{entries}\tmodified:   \"src/\\tab.rs\"\n"
        ),
        format!(
            "On branch x\nChanges not staged for commit:\n\tmodified:   src/{{a}}.rs\n{entries}"
        ),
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
