use tessbit::count_tokens;

fn compact(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(tessbit::Mode::Diff, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn summary(input: &str) -> String {
    tessbit::diff_summary(input).unwrap().0
}

fn git_file(name: &str, body: &str) -> String {
    format!(
        "diff --git a/{name} b/{name}\nindex 9ac712a..bf544b2 100644\n--- a/{name}\n+++ b/{name}\n{body}"
    )
}

fn basic() -> String {
    git_file("src/panel.rs", "@@ -1 +1 @@ fn panel() {\n-old\n+new\n")
}

fn unchanged(input: &str) {
    assert_eq!(compact(input), input);
}

fn headerless(input: &str) -> String {
    input.replace("diff --git a/src/panel.rs b/src/panel.rs\n", "")
}

fn changes(text: &str) -> Vec<&str> {
    text.split_inclusive('\n')
        .filter(|line| {
            (line.starts_with('+') || line.starts_with('-'))
                && !line.starts_with("--- ")
                && !line.starts_with("+++ ")
        })
        .collect()
}

#[test]
fn diff_multiple_files_preserve_paths_and_file_boundaries() {
    let input = format!(
        "{}{}",
        basic(),
        git_file("src/other.rs", "@@ -1 +1 @@ fn other() {\n-old2\n+new2\n")
    );
    let output = compact(&input);
    assert_eq!(output.matches("index 9ac712a..bf544b2 100644\n").count(), 2);
    assert_eq!(output.matches("--- a/").count(), 2);
    assert_eq!(output.matches("+++ b/").count(), 2);
    assert!(output.contains("--- a/src/panel.rs\n+++ b/src/panel.rs\n"));
    assert!(output.contains("--- a/src/other.rs\n+++ b/src/other.rs\n"));
    assert!(output.find("fn panel()").unwrap() < output.find("fn other()").unwrap());
    assert_eq!(changes(&output), changes(&input));
}

#[test]
fn diff_two_hunks_keep_full_headers_and_count_context_separately() {
    let input = git_file(
        "src/panel.rs",
        "@@ -4,3 +4,3 @@ fn setup() {\n long leading context();\n-old\n+new\n long trailing context();\n@@ -82,2 +82,2 @@ fn close() {\n long second context();\n-old2\n+new2\n",
    );
    let output = summary(&input);
    assert!(output.contains("@@ -4,3 +4,3 @@ fn setup() {\n"));
    assert!(output.contains("@@ -82,2 +82,2 @@ fn close() {\n"));
    assert_eq!(output.matches("=1\n").count(), 0);
    assert_eq!(changes(&output), changes(&input));
}

#[test]
fn diff_corpus_93_preserves_both_complete_hunks_and_all_changes() {
    let input = concat!(
        "diff --git a/src/panel.rs b/src/panel.rs\nindex 9ac712a..bf544b2 100644\n",
        "--- a/src/panel.rs\n+++ b/src/panel.rs\n",
        "@@ -4,7 +4,7 @@ fn setup() {\n     read();\n     check();\n     prepare();\n",
        "-    retries(2);\n+    retries(3);\n     save();\n     clear();\n }\n",
        "@@ -82,7 +82,7 @@ fn close() {\n     stop();\n     check();\n     flush();\n",
        "-    timeout(90);\n+    timeout(120);\n     wait();\n     reset();\n }\n",
    );
    let output = summary(input);
    assert_eq!(input.len(), 384);
    assert_eq!(
        output,
        "src/panel.rs\n@@ -4,7 +4,7 @@ fn setup() {\n-    retries(2);\n+    retries(3);\n\
         @@ -82,7 +82,7 @@ fn close() {\n-    timeout(90);\n+    timeout(120);\n"
    );
    assert_eq!(tessbit::diff_summary(input).unwrap().1, 16);
    assert!(count_tokens(&output).unwrap() <= count_tokens(input).unwrap());
    assert_eq!(
        compact(input),
        input.replacen("diff --git a/src/panel.rs b/src/panel.rs\n", "", 1)
    );
}

#[test]
fn diff_code_starting_with_signs_is_never_a_file_boundary() {
    let body = "@@ -1,4 +1,4 @@\n--- a/not-a-file\n--- a/not-a-file\n--duplicate\n--duplicate\n+++ b/not-a-file\n+++ b/not-a-file\n++duplicate\n++duplicate\n";
    let input = git_file("src/signs.rs", body);
    let output = compact(&input);
    assert!(output.ends_with(body));
    assert_eq!(output.matches("--- a/not-a-file\n").count(), 2);
    assert_eq!(output.matches("+++ b/not-a-file\n").count(), 2);
    assert_eq!(output.matches("--duplicate\n").count(), 2);
    assert_eq!(output.matches("++duplicate\n").count(), 2);
}

#[test]
fn diff_no_newline_markers_preserve_both_sides_and_order() {
    for ending in ["\n", ""] {
        let body = format!(
            "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file{ending}"
        );
        let output = compact(&git_file("src/end.rs", &body));
        assert!(output.ends_with(&body));
        assert_eq!(output.matches("\\ No newline at end of file").count(), 2);
        assert_eq!(output.ends_with('\n'), !ending.is_empty());
    }
}

#[test]
fn diff_whitespace_only_changes_keep_every_byte_and_duplicate() {
    let body = "@@ -1,3 +1,3 @@\n-\t  \n-  keep  \t\n-  keep  \t\n+ \t \n+ keep \t \n+ keep \t \n";
    let output = compact(&git_file("src/spaces.rs", body));
    assert!(output.ends_with(body));
}

#[test]
fn diff_context_with_no_newline_marker_is_kept_with_its_line() {
    let body = "@@ -1,2 +1,2 @@\n-old\n+new\n final context  \t\n\\ No newline at end of file\n";
    let output = compact(&git_file("src/end.rs", body));
    assert!(output.ends_with(body));
}

#[test]
fn diff_plain_unified_input_keeps_both_path_headers() {
    let input = "--- src/panel.rs\n+++ src/panel.rs\n@@ -1,3 +1,3 @@ section\n a very long leading context line();\n-old\n+new\n a very long trailing context line();\n";
    let output = summary(input);
    assert_eq!(
        output,
        "--- src/panel.rs\n+++ src/panel.rs\n@@ -1,3 +1,3 @@ section\n-old\n+new\n"
    );
}

#[test]
fn diff_plain_git_paths_and_repeated_file_sections_are_preserved() {
    let body = "@@ -1,2 +1,2 @@\n a very long unchanged context line();\n-old\n+new\n";
    let input = format!("--- a/file\n+++ b/file\n{body}--- a/file\n+++ b/file\n{body}");
    let output = summary(&input);
    assert_ne!(input, output);
    assert_eq!(output.matches("--- a/file\n+++ b/file\n").count(), 2);
    assert_eq!(output.matches("@@ -1,2 +1,2 @@\n").count(), 2);
    assert_eq!(changes(&input), changes(&output));
}

#[test]
fn diff_git_header_without_index_is_redundant_too() {
    let input = basic().replace("index 9ac712a..bf544b2 100644\n", "");
    assert_eq!(
        compact(&input),
        input
            .strip_prefix("diff --git a/src/panel.rs b/src/panel.rs\n")
            .unwrap()
    );
}

#[test]
fn diff_zero_length_ranges_and_omitted_counts_are_validated() {
    for body in [
        "@@ -0,0 +1,2 @@ insert\n+one\n+two\n@@ -5 +7 @@ next\n-old\n+new\n",
        "@@ -1,2 +0,0 @@ delete\n-one\n-two\n@@ -7 +5 @@ next\n-old\n+new\n",
    ] {
        assert!(compact(&git_file("src/ranges.rs", body)).ends_with(body));
    }
}

#[test]
fn diff_input_cut_inside_a_hunk_keeps_every_row_and_says_so() {
    let context: String = (0..8)
        .map(|i| format!(" unchanged line {i}();\n"))
        .collect();
    let added: String = (0..12).map(|i| format!("+added {i}\n")).collect();
    let first = "@@ -1,9 +1,9 @@ first\n";
    let second = "@@ -40,20 +40,32 @@ second\n";
    let whole = git_file(
        "src/panel.rs",
        &format!("{first}{context}-old\n+new\n{second}{context}-gone\n{added}"),
    );
    let lines: Vec<_> = whole.split_inclusive('\n').collect();
    let hunk_ends = 5 + 10;
    for end in 5..=lines.len() {
        let input = lines[..end].concat();
        assert_eq!(compact(&input), headerless(&input));
        let output = summary(&input);
        assert_eq!(changes(&output), changes(&input), "{output}");
        for header in [first, second] {
            assert_eq!(output.contains(header), input.contains(header));
        }
        assert_eq!(
            output.ends_with("… input ends inside this hunk\n"),
            end != hunk_ends,
            "{output}"
        );
    }
    for end in 1..5 {
        let input = lines[..end].concat();
        unchanged(&input);
        assert_eq!(tessbit::diff_summary(&input), None);
    }
}

#[test]
fn diff_cut_after_a_no_newline_marker_without_a_newline_is_byte_exact() {
    let input = git_file(
        "src/a.rs",
        "@@ -1,2 +1,2 @@\n keep\n-old\n\\ No newline at end of file",
    );
    unchanged(&input);
    assert_eq!(tessbit::diff_summary(&input), None);
    let whole = format!("{input}\n+new\n\\ No newline at end of file");
    assert_eq!(
        summary(&whole),
        whole
            .replacen(&whole[..whole.find("@@").unwrap()], "src/a.rs\n", 1)
            .replace(" keep\n", "")
    );
}

#[test]
fn diff_only_the_last_section_can_be_cut() {
    let cut = git_file("src/cut.rs", "@@ -1,9 +1,9 @@\n-old\n+new\n");
    for after in ["done\n".to_owned(), basic()] {
        let output = summary(&format!("{}{cut}{after}{}", basic(), basic()));
        assert!(output.contains(&cut), "{output}");
        assert!(!output.contains("input ends"), "{output}");
    }
}

#[test]
fn diff_count_mismatch_returns_the_entire_original() {
    for body in [
        "@@ -1,2 +1 @@\n-old\n+new\n+extra\n",
        "@@ -1 +1,2 @@\n-old\n-extra\n+new\n",
        "@@ -1,2 +1,2 @@\n-old\n+new\n@@ -5 +5 @@\n-a\n+b\n",
    ] {
        unchanged(&git_file("src/counts.rs", body));
    }
}

#[test]
fn diff_binary_input_is_byte_exact() {
    for binary in [
        "Binary files a/src/panel.rs and b/src/panel.rs differ\n",
        "GIT binary patch\nliteral 3\nKcmZQzWC8#H2LJ>B\n",
    ] {
        unchanged(&format!(
            "diff --git a/src/panel.rs b/src/panel.rs\nindex 9ac712a..bf544b2 100644\n{binary}"
        ));
    }
}

#[test]
fn diff_combined_input_is_byte_exact() {
    for input in [
        "diff --cc src/panel.rs\nindex aaaa,bbbb..cccc\n@@@ -1 -1 +1 @@@\n--old\n++new\n",
        "diff --combined src/panel.rs\n@@@ -1 -1 +1 @@@\n--old\n++new\n",
    ] {
        unchanged(input);
    }
    unchanged(&basic().replace("@@ -1 +1 @@", "@@@ -1 -1 +1 @@@"));
}

#[test]
fn diff_rename_input_is_byte_exact() {
    let input = "diff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\n";
    unchanged(input);
    unchanged(&basic().replace("b/src/panel.rs", "b/src/renamed.rs"));
}

#[test]
fn diff_mode_changes_are_byte_exact() {
    for metadata in [
        "old mode 100644\nnew mode 100755\n",
        "new file mode 100644\n",
        "deleted file mode 100644\n",
    ] {
        unchanged(&basic().replacen("index ", &format!("{metadata}index "), 1));
    }
}

#[test]
fn diff_color_input_is_byte_exact() {
    unchanged(&basic().replace("-old", "\x1b[31m-old\x1b[0m"));
    unchanged(&format!("\x1b[1m{}\x1b[0m", basic()));
}

#[test]
fn diff_unsupported_git_sections_stay_verbatim_beside_compacted_ones() {
    let rename = "diff --git a/a b/b\nsimilarity index 100%\nrename from a\nrename to b\n";
    let binary = "diff --git a/x.bin b/x.bin\nindex 9ac712a..bf544b2 100644\nBinary files a/x.bin and b/x.bin differ\n";
    let input = format!("{rename}{}{binary}", basic());
    assert_eq!(
        compact(&input),
        format!("{rename}{}{binary}", compact(&basic()))
    );
    assert_ne!(compact(&basic()), basic());
    unchanged(&format!("{rename}{binary}"));
}

#[test]
fn diff_created_and_deleted_files_keep_mode_index_and_every_line() {
    let body: String = (1..=12).map(|i| format!("+line {i}\n")).collect();
    let created = format!(
        "diff --git a/src/new.rs b/src/new.rs\nnew file mode 100644\nindex 0000000..1c01bdf\n--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1,12 @@\n{body}"
    );
    let deleted = format!(
        "diff --git a/src/old.rs b/src/old.rs\ndeleted file mode 100755\nindex 1c01bdf..0000000\n--- a/src/old.rs\n+++ /dev/null\n@@ -1,12 +0,0 @@\n{}",
        body.replace('+', "-")
    );
    for input in [
        created.clone(),
        deleted.clone(),
        format!("{created}{}{deleted}", basic()),
    ] {
        let output = compact(&input);
        assert_eq!(
            output,
            input
                .replace("diff --git a/src/new.rs b/src/new.rs\n", "")
                .replace("diff --git a/src/old.rs b/src/old.rs\n", "")
                .replace("diff --git a/src/panel.rs b/src/panel.rs\n", "")
        );
    }
    unchanged(&created.replace("--- /dev/null", "--- a/src/new.rs"));
    unchanged(&deleted.replace("+++ /dev/null", "+++ b/src/old.rs"));
    unchanged(&created.replace("new file mode 100644", "new file mode 120000"));
    unchanged(&created.replace("+++ b/src/new.rs", "+++ b/src/other.rs"));
}

#[test]
fn diff_ambiguous_paths_and_headers_are_byte_exact() {
    for input in [
        basic().replace("src/panel.rs", "src/space name.rs"),
        basic().replace("src/panel.rs", "\"src/quoted.rs\""),
        basic().replace("--- a/src/panel.rs\n", "--- a/src/panel.rs\t2026-01-01\n"),
        basic().replace("--- a/src/panel.rs", "--- /dev/null"),
        basic().replace("index 9ac712a..bf544b2 100644", "index ???"),
        basic().replace("diff --git a/src/panel.rs", "diff --git a/src/other.rs"),
    ] {
        unchanged(&input);
    }
}

#[test]
fn diff_unknown_metadata_and_plain_text_are_byte_exact() {
    unchanged(&basic().replacen("index ", "unknown metadata\nindex ", 1));
    unchanged("not a patch\n");
    unchanged("");
}

#[test]
fn diff_rows_outside_sections_stay_while_sections_shrink() {
    let context: String = (0..8)
        .map(|i| format!(" unchanged line {i}();\n"))
        .collect();
    let section = git_file(
        "src/panel.rs",
        &format!("@@ -1,9 +1,9 @@\n{context}-old\n+new\n"),
    );
    let status = "On branch main\nChanges not staged for commit:\n\tmodified:   src/panel.rs\n\n";
    let stat = " src/panel.rs | 2 +-\n 1 file changed, 1 insertion(+), 1 deletion(-)\n\n";
    let tail = " fn tail() {\n-was\n+is\n@@ -70 +70 @@ fn next() {\n-x\n+y\n";
    for (before, between, after) in [
        (status, "", ""),
        (stat, "", ""),
        ("", "", "done\n"),
        ("", "", "done"),
        (status, "commit 9ac712a\n\n    message\n\n", "done\n"),
        (tail, "", ""),
    ] {
        let input = format!("{before}{section}{between}{section}{after}");
        assert_eq!(compact(&input), headerless(&input));
        let shown = summary(&section);
        assert_eq!(
            summary(&input),
            format!("{before}{shown}{between}{shown}{after}")
        );
    }
    unchanged(tail);
    assert_eq!(tessbit::diff_summary(tail), None);
}

#[test]
fn diff_kept_rows_that_read_as_a_dropped_header_keep_the_whole_input() {
    let git = basic();
    let bare = headerless(&git);
    let mode = "diff --git a/src/panel.rs b/src/panel.rs\nold mode 100644\nnew mode 100755\n";
    for input in [
        format!("{git}{bare}"),
        format!("{bare}{git}"),
        format!("{mode}{git}"),
        format!(
            "index 9ac712a..bf544b2 100644\n{}",
            git.replace("index 9ac712a..bf544b2 100644\n", "")
        ),
    ] {
        unchanged(&input);
    }
}

pub(super) fn random_from(case: u64) -> impl FnMut(usize) -> usize {
    let mut state = case;
    move |limit| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % limit
    }
}

fn restore_diff(output: &str) -> String {
    let lines: Vec<_> = output.split_inclusive('\n').collect();
    let mut owner = String::new();
    let mut starts = std::collections::BTreeMap::new();
    for (at, line) in lines.iter().enumerate() {
        if line.starts_with("diff --git ") {
            owner = line.to_string();
        }
        let Some(&[old, new, hunk]) = lines.get(at..at + 3) else {
            continue;
        };
        let name = match (old.strip_prefix("--- "), new.strip_prefix("+++ ")) {
            (Some("/dev/null\n"), Some(new)) => new.strip_prefix("b/"),
            (Some(old), Some("/dev/null\n")) => old.strip_prefix("a/"),
            (Some(old), Some(new)) => new
                .strip_prefix("b/")
                .filter(|name| old.strip_prefix("a/") == Some(name)),
            _ => None,
        };
        let Some(name) = name.filter(|_| hunk.starts_with("@@ ")) else {
            continue;
        };
        let name = name.trim_end();
        let header = format!("diff --git a/{name} b/{name}\n");
        if std::mem::take(&mut owner) != header {
            let metadata = lines[..at]
                .iter()
                .rev()
                .take(2)
                .take_while(|line| line.starts_with("index ") || line.contains(" file mode "))
                .count();
            starts.insert(at - metadata, header);
        }
    }
    let mut restored = String::new();
    for (at, line) in lines.iter().enumerate() {
        restored.push_str(starts.get(&at).map_or("", String::as_str));
        restored.push_str(line);
    }
    restored
}

#[test]
fn diff_random_mixtures_restore_every_byte() {
    let edit = "@@ -1,3 +1,3 @@ fn edit() {\n keep\n-old\n+new\n keep\n";
    let signs = "@@ -1,2 +1,2 @@\n--- a/src/a.rs\n-x\n+++ b/src/a.rs\n+y\n@@ -9 +9 @@\n-p\n+q\n";
    let new_file = "diff --git a/src/n.rs b/src/n.rs\nnew file mode 100644\nindex 0000000..1c01bdf\n--- /dev/null\n+++ b/src/n.rs\n@@ -0,0 +1,2 @@\n+one\n+two\n";
    let old_file = "diff --git a/src/o.rs b/src/o.rs\ndeleted file mode 100644\nindex 1c01bdf..0000000\n--- a/src/o.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-one\n";
    let pieces = [
        git_file("src/a.rs", edit),
        git_file("src/b.rs", edit),
        git_file("src/s.rs", signs),
        new_file.to_owned(),
        old_file.to_owned(),
        git_file("src/two words.rs", edit),
        git_file("src/a.rs", "@@ -1,9 +1 @@\n-old\n+new\n"),
        "diff --git a/src/a.rs b/src/a.rs\nold mode 100644\nnew mode 100755\n".to_owned(),
        "diff --git a/x.bin b/x.bin\nindex 9ac712a..bf544b2 100644\nBinary files a/x.bin and b/x.bin differ\n".to_owned(),
        "On branch main\n\tmodified:   src/a.rs\n\n".to_owned(),
        " src/a.rs | 2 +-\n\n".to_owned(),
        "done\n".to_owned(),
        " tail();\n-was\n+is\n@@ -70 +70 @@\n-x\n+y\n".to_owned(),
        format!("--- a/src/a.rs\n+++ b/src/a.rs\n{edit}"),
        format!("--- plain.rs\n+++ plain.rs\n{edit}"),
        "index 9ac712a..bf544b2 100644\n".to_owned(),
        "new file mode 100644\n".to_owned(),
    ];
    let mut shrunk = 0;
    for case in 0..600u64 {
        let mut random = random_from(case);
        let mut input = String::new();
        for _ in 0..1 + random(6) {
            let common = random(3) > 0;
            input.push_str(&pieces[random(if common { 5 } else { pieces.len() })]);
            if random(4) == 0 {
                input.push_str(&pieces[9 + random(3)]);
            }
        }
        if random(3) == 0 {
            let lines: Vec<_> = input.split_inclusive('\n').collect();
            input = lines[..1 + random(lines.len())].concat();
        }
        if random(8) == 0 {
            input.pop();
        }
        let output = compact(&input);
        if output != input {
            shrunk += 1;
            assert_eq!(restore_diff(&output), input, "case {case}\n{output}");
        }
    }
    assert!(shrunk > 200, "{shrunk}");
}

#[test]
fn summary_never_hides_other_output_after_a_cut_hunk() {
    let numbered = |from: usize, to: usize| -> String {
        (from..=to)
            .map(|n| format!("     let value_{n} = compute({n});\n"))
            .collect()
    };
    let stat = " c.txt    | 1 +\n src/a.rs | 6 +++---\n src/b.rs | 6 +++---\n 3 files changed, 7 insertions(+), 6 deletions(-)\n";
    let before_change = git_file("src/a.rs", &format!("@@ -7,9 +7,9 @@\n{}", numbered(7, 9)));
    let after_change = git_file(
        "src/a.rs",
        &format!("@@ -7,9 +7,9 @@\n{}-old\n+new\n", numbered(7, 9)),
    );
    let two_left = format!("{after_change}{}", numbered(11, 13));
    for (cut, other) in [
        (&before_change, stat.to_owned()),
        (&before_change, format!("{stat}- item\n")),
        (&before_change, format!("{stat}+ item\n")),
        (&after_change, stat.to_owned()),
        (&two_left, stat.to_owned()),
        (&two_left, format!("{stat}- item\ndone\n")),
    ] {
        let output = summary(&format!("{cut}{other}"));
        assert!(output.contains(&other), "{output}");
        assert!(
            output.starts_with("src/a.rs\n@@ -7,9 +7,9 @@\n"),
            "{output}"
        );
    }
}

#[test]
fn summary_keeps_a_whole_hunk_when_the_next_row_could_belong_to_it() {
    let hunk = "@@ -1,3 +1,3 @@\n lead\n-old\n+new\n tail\n";
    let section = git_file("src/a.rs", hunk);
    for other in [" src/a.rs | 2 +-\n", "- item\n", "+extra\n"] {
        assert_eq!(
            summary(&format!("{section}{section}{other}")),
            format!("{}src/a.rs\n{hunk}{other}", summary(&section))
        );
    }
}

#[test]
fn summary_random_mixtures_keep_every_row_outside_sections() {
    let mut shrunk = 0;
    for case in 0..2000u64 {
        let mut random = random_from(case);
        let (mut input, mut outside) = (String::new(), Vec::new());
        for part in 0..1 + random(4) {
            let long = random(2) == 0;
            let (lead, tail) = if long { (30, 30) } else { (3, 3) };
            let (old, new) = (1 + random(2), 1 + random(12));
            let mut rows: Vec<String> = (0..lead).map(|n| format!(" lead {n}\n")).collect();
            rows.extend((0..old).map(|n| format!("-old {n}\n")));
            rows.extend((0..new).map(|n| format!("+new {n}\n")));
            rows.extend((0..tail).map(|n| format!(" tail {n}\n")));
            let cut = random(2) == 0;
            if cut {
                let earliest = if long { 0 } else { lead + old + new };
                let latest = if long {
                    lead + old + new
                } else {
                    rows.len() - 1
                };
                rows.truncate(earliest + random(latest - earliest + 1));
            }
            let context = lead + tail;
            let body = format!(
                "@@ -1,{} +1,{} @@\n{}",
                context + old,
                context + new,
                rows.concat()
            );
            input.push_str(&git_file("src/a.rs", &body));
            let count = if cut && !long {
                4 + random(9)
            } else {
                1 + random(12)
            };
            for row in 0..count {
                let sign = match random(12) {
                    0 if row > 3 => "-",
                    1 if row > 3 => "+",
                    2 if row > 3 => "",
                    _ => " ",
                };
                let line = format!("{sign}outside {part} {row}\n");
                input.push_str(&line);
                outside.push(line);
            }
        }
        let Some((output, _)) = tessbit::diff_summary(&input) else {
            continue;
        };
        shrunk += 1;
        let kept: Vec<_> = output
            .split_inclusive('\n')
            .filter(|line| line.contains("outside "))
            .collect();
        assert_eq!(kept, outside, "case {case}\n{input}\n{output}");
    }
    assert!(shrunk > 1000, "{shrunk}");
}

#[test]
fn diff_crlf_nul_and_other_controls_are_byte_exact() {
    unchanged(&basic().replace('\n', "\r\n"));
    for control in ['\0', '\x07', '\r'] {
        unchanged(&basic().replace("+new", &format!("+new{control}")));
    }
}

#[test]
fn diff_incomplete_lines_are_byte_exact() {
    let input = basic();
    unchanged(input.trim_end_matches('\n'));
    unchanged("--- file\n+++ file\n@@ -1 +1 @@");
}

#[test]
fn diff_invalid_ranges_overflow_overlap_and_gap_mismatch_are_byte_exact() {
    for header in [
        "@@ -0 +1 @@",
        "@@ -1,0 +1,0 @@",
        "@@ -1,-2 +1,2 @@",
        "@@ -18446744073709551615,2 +1,2 @@",
        "@@ -18446744073709551616 +1 @@",
        "@@ -1 +2 @@",
        "@@ -1 +1 @@bad section",
    ] {
        unchanged(&basic().replace("@@ -1 +1 @@ fn panel() {", header));
    }
    for header in ["@@ -1 +1 @@", "@@ -5 +6 @@"] {
        unchanged(&format!("{}{header}\n-old2\n+new2\n", basic()));
    }
}

#[test]
fn diff_invalid_no_newline_markers_are_byte_exact() {
    for body in [
        "@@ -1 +1 @@\n\\ No newline at end of file\n-old\n+new\n",
        "@@ -1,2 +1 @@\n-old\n\\ No newline at end of file\n-more\n+new\n",
        "@@ -1 +1 @@\n-old\n+new\n\\ No newline at end of file\n@@ -3 +3 @@\n-a\n+b\n",
    ] {
        unchanged(&git_file("src/end.rs", body));
    }
}

#[test]
fn diff_context_only_hunk_is_uncertain_and_byte_exact() {
    unchanged(&git_file("src/context.rs", "@@ -1 +1 @@\n context only\n"));
}

#[test]
fn diff_token_increase_with_fewer_bytes_keeps_original() {
    let input = "--- file\n+++ file\n@@ -1,2 +1,2 @@\n information\n-old\n+new\n";
    let candidate = input.replace(" information\n", "=1\n");
    assert!(candidate.len() < input.len());
    assert!(count_tokens(&candidate).unwrap() > count_tokens(input).unwrap());
    unchanged(input);
}

#[test]
fn diff_unmeasurable_spans_and_oversize_input_keep_original() {
    let input = git_file(
        "src/span.rs",
        &format!("@@ -1 +1 @@\n-{}\n+new\n", "a".repeat(65537)),
    );
    unchanged(&input);
    let large = format!("{}{}", basic(), "a".repeat(8 * 1024 * 1024));
    unchanged(&large);
}

#[test]
fn diff_index_metadata_is_preserved_and_unicode_paths_work() {
    let input = git_file("src/한글.rs", "@@ -1 +1 @@ 이름\n-이전  \t\n+이후  \t\n");
    let output = compact(&input);
    assert_eq!(
        output,
        input.lines().skip(1).collect::<Vec<_>>().join("\n") + "\n"
    );
}

#[test]
fn diff_short_input_and_second_compaction_are_byte_exact() {
    unchanged("--- f\n+++ f\n@@ -1 +1 @@\n-a\n+b\n");
    let input = git_file(
        "src/panel.rs",
        "@@ -1,2 +1,2 @@\n very long context that can be omitted();\n-old\n+new\n",
    );
    let output = compact(&input);
    assert_ne!(input, output);
    unchanged(&output);
}

#[cfg(unix)]
#[test]
fn summarize_diff_keeps_the_original_and_prints_a_recovery_line() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = std::env::temp_dir().join(format!("tessbit-diff-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let context: String = (0..8)
        .map(|i| format!(" unchanged line {i}();\n"))
        .collect();
    let input = git_file(
        "src/panel.rs",
        &format!("@@ -1,9 +1,9 @@\n{context}-old\n+new\n"),
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
        .args(["summarize", "diff", "--keep", "full.log"])
        .current_dir(&dir)
        .env("HOME", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let original = std::fs::read(dir.join("full.log")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(original, input.as_bytes());
    assert_eq!(
        out,
        "src/panel.rs\n@@ -1,9 +1,9 @@\n-old\n+new\n[12 omitted | cat -- full.log]\n"
    );
}

#[test]
fn summary_keeps_ends_of_long_added_runs_and_every_removed_line() {
    let added: String = (1..=30).map(|i| format!("+line {i}\n")).collect();
    let new_file = format!(
        "diff --git a/src/new.rs b/src/new.rs\nnew file mode 100644\nindex 0000000..bf544b2\n\
         --- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1,30 @@\n{added}"
    );
    let removed: String = (1..=12).map(|i| format!("-old {i}\n")).collect();
    let short: String = (1..=9).map(|i| format!("+new {i}\n")).collect();
    let edit = git_file(
        "src/edit.rs",
        &format!("@@ -1,13 +1,10 @@ fn edit() {{\n keep\n{removed}{short}"),
    );
    let input = format!("{new_file}{edit}");
    let (out, omitted) = tessbit::diff_summary(&input).unwrap();
    let head: String = (1..=6).map(|i| format!("+line {i}\n")).collect();
    assert!(
        out.contains(&format!(
            "@@ -0,0 +1,30 @@\n{head}… 22 more added lines\n+line 29\n+line 30\n"
        )),
        "{out}"
    );
    assert!(out.contains(&format!("{removed}{short}")), "{out}");
    assert!(
        out.starts_with("new src/new.rs\n@@ -0,0 +1,30 @@\n"),
        "{out}"
    );
    assert!(out.contains("\nsrc/edit.rs\n@@ -1,13 +1,10 @@ fn edit() {\n-old 1\n"));
    assert_eq!(omitted, 22 + 1 + 5 + 4);
}

#[test]
fn summary_names_each_file_kind_and_keeps_context_between_changes() {
    let created = "diff --git a/src/new.rs b/src/new.rs\nnew file mode 100644\nindex 0000000..1c01bdf\n\
                   --- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1 @@\n+fresh\n";
    let script = "diff --git a/run.sh b/run.sh\nnew file mode 100755\nindex 0000000..1c01bdf\n\
                  --- /dev/null\n+++ b/run.sh\n@@ -0,0 +1 @@\n+echo\n";
    let deleted = "diff --git a/src/old.rs b/src/old.rs\ndeleted file mode 100644\nindex 1c01bdf..0000000\n\
                   --- a/src/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-stale\n";
    let rename =
        "diff --git a/a.rs b/b.rs\nsimilarity index 100%\nrename from a.rs\nrename to b.rs\n";
    let mode = "diff --git a/tool b/tool\nold mode 100644\nnew mode 100755\n";
    let binary = "diff --git a/x.bin b/x.bin\nindex 9ac712a..bf544b2 100644\nBinary files a/x.bin and b/x.bin differ\n";
    let edit = git_file(
        "src/edit.rs",
        "@@ -1,6 +1,6 @@\n lead\n-a\n+b\n middle one\n middle two\n-c\n+d\n tail\n",
    );
    let input = format!("{created}{script}{deleted}{rename}{mode}{binary}{edit}");
    let (out, omitted) = tessbit::diff_summary(&input).unwrap();
    assert_eq!(
        out,
        format!(
            "new src/new.rs\n@@ -0,0 +1 @@\n+fresh\n\
             new file mode 100755\nnew run.sh\n@@ -0,0 +1 @@\n+echo\n\
             deleted src/old.rs\n@@ -1 +0,0 @@\n-stale\n\
             {rename}{mode}{binary}\
             src/edit.rs\n@@ -1,6 +1,6 @@\n-a\n+b\n=2\n-c\n+d\n"
        )
    );
    assert_eq!(omitted, 5 + 4 + 5 + 8);
    assert_eq!(changes(&out), changes(&input));
}

#[test]
fn summary_keeps_git_headers_for_paths_that_read_like_body_lines() {
    for name in ["-dash.rs", "+plus.rs", "=3", "…more"] {
        let out = summary(&git_file(name, "@@ -1,2 +1,2 @@\n-old\n+new\n context\n"));
        assert!(
            out.starts_with(&format!(
                "index 9ac712a..bf544b2 100644\n--- a/{name}\n+++ b/{name}\n"
            )),
            "{out}"
        );
    }
}
