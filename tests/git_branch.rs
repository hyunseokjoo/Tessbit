use tessbit::{Mode, count_tokens};

fn filter(input: &str) -> String {
    let mut out = Vec::new();
    tessbit::filter(Mode::GitBranch, input.as_bytes(), &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn name_ok(name: &str) -> bool {
    !name.is_empty() && !name.contains([' ', '\t', '[', ']'])
}

/// `(name, remotes)` of a local line with a marker.
fn marked(line: &str) -> Option<(&str, Vec<&str>)> {
    let body = line.get(2..)?;
    let (name, marks) = body.strip_suffix(']')?.split_once(" [")?;
    let marks: Vec<&str> = marks.split(' ').collect();
    (["* ", "+ ", "  "].contains(&&line[..2]) && name_ok(name) && marks.iter().all(|m| name_ok(m)))
        .then_some((name, marks))
}

fn branch_shaped(line: &str) -> bool {
    if let Some(rest) = line.strip_prefix("  remotes/") {
        return match rest.split_once(" -> ") {
            Some((name, target)) => name_ok(name) && name_ok(target),
            None => name_ok(rest),
        };
    }
    (line.starts_with("* (") && line.ends_with(')'))
        || marked(line).is_some()
        || (["* ", "+ ", "  "].iter().any(|m| line.starts_with(m)) && name_ok(&line[2..]))
}

/// Independent decoder for the documented format.
fn restore(output: &str) -> String {
    let lines: Vec<&str> = output.split('\n').collect();
    let mut restored: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !branch_shaped(lines[i]) {
            restored.push(lines[i].to_owned());
            i += 1;
            continue;
        }
        let start = i;
        while i < lines.len() && branch_shaped(lines[i]) {
            i += 1;
        }
        let block = &lines[start..i];
        if !block.iter().any(|l| marked(l).is_some()) {
            restored.extend(block.iter().map(|l| l.to_string()));
            continue;
        }
        let mut remotes = Vec::new();
        for line in block {
            if let Some(remote) = line.strip_prefix("  remotes/") {
                remotes.push(remote.to_owned());
            } else if let Some((name, marks)) = marked(line) {
                restored.push(format!("{}{name}", &line[..2]));
                remotes.extend(marks.iter().map(|m| format!("{m}/{name}")));
            } else {
                restored.push(line.to_string());
            }
        }
        let sort_key = |r: &String| r.split(" -> ").next().unwrap().to_owned();
        remotes.sort_by_key(sort_key);
        restored.extend(remotes.iter().map(|r| format!("  remotes/{r}")));
    }
    restored.join("\n")
}

fn assert_folds(input: &str, expected: &str) {
    let output = filter(input);
    assert_eq!(output, expected);
    assert_eq!(restore(&output), input);
    assert!(count_tokens(&output).unwrap() < count_tokens(input).unwrap());
}

#[test]
fn remote_copies_of_local_branches_fold_into_a_marker() {
    let input = "\
+ chore/migration-numbering
+ develop
  feat/tb115-json-summary
* feat/tb120-git-branch
+ feat/tb19-codex-register
  main
  pr73
  remotes/origin/HEAD -> origin/main
  remotes/origin/develop
  remotes/origin/feat/tb19-codex-register
  remotes/origin/feat/tb56-deliver-once
  remotes/origin/main
";
    assert_folds(
        input,
        "\
+ chore/migration-numbering
+ develop [origin]
  feat/tb115-json-summary
* feat/tb120-git-branch
+ feat/tb19-codex-register [origin]
  main [origin]
  pr73
  remotes/origin/HEAD -> origin/main
  remotes/origin/feat/tb56-deliver-once
",
    );
}

#[test]
fn several_remotes_detached_head_and_compound_output() {
    let input = "\
---BR
* (HEAD detached at origin/main)
  main
  topic
  remotes/fork/main
  remotes/origin/HEAD -> origin/main
  remotes/origin/main
  remotes/origin/release
  remotes/upstream/main
  remotes/upstream/topic
---WT
/w/a  4ff1b84 [main]";
    assert_folds(
        input,
        "\
---BR
* (HEAD detached at origin/main)
  main [fork origin upstream]
  topic [upstream]
  remotes/origin/HEAD -> origin/main
  remotes/origin/release
---WT
/w/a  4ff1b84 [main]",
    );
}

#[test]
fn unrestorable_or_unsupported_input_passes_through() {
    for input in [
        // Remotes not in git's default order (`--sort=-committerdate`).
        "  main\n  topic\n  remotes/origin/topic\n  remotes/origin/main\n",
        // Already marker-shaped.
        "  main [origin]\n  topic\n  remotes/origin/topic\n",
        // The same local name twice (two listings back to back).
        "  main\n  main\n  remotes/origin/main\n",
        // Verbose listings, CRLF, ANSI, remote-only listings.
        "  main 4ff1b84 msg\n  remotes/origin/main 4ff1b84 msg\n",
        "  main\r\n  remotes/origin/main\r\n",
        "  \x1b[31mmain\x1b[m\n  remotes/origin/main\n",
        "  origin/HEAD -> origin/main\n  origin/main\n",
        "",
    ] {
        assert_eq!(filter(input), input, "{input:?}");
    }
}

#[test]
fn a_local_line_after_the_remotes_is_left_unfolded() {
    // Restoring puts remotes last, so this block would not round-trip.
    let input = "  main\n  remotes/origin/main\n  late\nother\n  b\n  remotes/origin/b\n";
    let output = filter(input);
    assert_eq!(
        output,
        "  main\n  remotes/origin/main\n  late\nother\n  b [origin]\n"
    );
    assert_eq!(restore(&output), input);
}

#[test]
fn only_ascii_space_and_tab_end_a_name() {
    // NBSP and form feed are part of a name, as git allows; a decoder that
    // splits only on ASCII space and tab must read the same blocks.
    for odd in ["x\u{a0}y", "x\u{c}y", "x\u{3000}y"] {
        let input = format!("  a\n  remotes/origin/a\n  {odd}\n");
        let output = filter(&input);
        assert_eq!(restore(&output), input, "{odd:?}");
    }
    let input = "  a\n  remotes/origin/a\n  z [b\u{a0}c]\n";
    assert_eq!(filter(input), input);
}
