use super::route::{Route, route};
use super::shell::{parse, program};

const PROGRAMS: &[&str] = &[
    "awk", "cargo", "cat", "cd", "cp", "cut", "diff", "echo", "egrep", "fd", "fdfind", "fgrep",
    "find", "gh", "git", "grep", "head", "jest", "jq", "ls", "make", "mkdir", "mv", "nice", "node",
    "nohup", "npm", "npx", "printf", "pwd", "pytest", "python", "python3", "rg", "rm", "sed",
    "sort", "stat", "tail", "timeout", "touch", "tr", "tree", "true", "tsc", "uniq", "vitest",
    "wc",
];

const PIPEFAIL: &str = "set -o pipefail; ";

const MAX_COMMAND: usize = 10_000;

pub(crate) fn stem(exe: &std::path::Path) -> Option<String> {
    Some(format!(" | {} ", super::shared::shell_path(exe)?))
}

pub(crate) fn recalls(command: &str) -> bool {
    parse(command).is_some_and(|script| {
        script.lists.iter().flatten().flatten().any(|stage| {
            program(&stage.words).is_some_and(|(name, args)| {
                name.rsplit('/').next() == Some("tessbit") && args.first() == Some(&"recall")
            })
        })
    })
}

fn splits(command: &str) -> bool {
    let mut rest = command;
    let mut in_command = false;
    loop {
        rest = rest.trim_start_matches(' ');
        if rest.is_empty() {
            return in_command;
        }
        let operator = ["&&", "||", ";", "|"]
            .iter()
            .find_map(|o| rest.strip_prefix(o));
        if let Some(after) = operator {
            if !in_command {
                return false;
            }
            in_command = false;
            rest = after;
            continue;
        }
        let Some(len) = literal(rest) else {
            return false;
        };
        if !in_command && !runs(&rest[..len]) {
            return false;
        }
        in_command = true;
        rest = &rest[len..];
    }
}

fn literal(text: &str) -> Option<usize> {
    if text.starts_with('=') {
        return None;
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./+-@%:,=".contains(c);
    let bare = text.find(|c| !plain(c)).unwrap_or(text.len());
    let quoted = match text[bare..].chars().next() {
        Some(quote @ ('\'' | '"')) => {
            let inside = text[bare + 1..].split_once(quote)?.0;
            let kept = |b: u8| {
                matches!(b, b' '..=b'~') && (quote == '\'' || !matches!(b, b'$' | b'`' | b'\\'))
            };
            if inside.is_empty() || !inside.bytes().all(kept) {
                return None;
            }
            inside.len() + 2
        }
        _ => 0,
    };
    let len = bare + quoted;
    let ends = text[len..].is_empty() || text[len..].starts_with([' ', ';', '&', '|']);
    (len > 0 && ends).then_some(len)
}

fn runs(name: &str) -> bool {
    PROGRAMS.contains(&name)
        || name.contains('/')
            && name.starts_with(|c: char| c.is_ascii_alphabetic() || "_./".contains(c))
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
}

pub(crate) fn rewrite(
    command: &str,
    stem: &str,
    store: bool,
    session: Option<&str>,
) -> Option<String> {
    if !splits(command) || (store && recalls(command)) {
        return None;
    }
    let script = parse(command)?;
    let stages = || script.lists.iter().flatten().flatten();
    let single = stages().count() == 1;
    let last_piped = script
        .lists
        .iter()
        .rposition(|list| list.iter().any(|p| p.len() > 1));

    let mut inserts: Vec<(usize, String)> = Vec::new();
    for (index, list) in script.lists.iter().enumerate() {
        let pipefail_ok = last_piped.is_none_or(|last| index > last);
        let mut pipefail_set = inserts.iter().any(|(_, text)| text == PIPEFAIL);
        for pipeline in list {
            let Some(route) = route(pipeline, single, store) else {
                continue;
            };
            if pipeline.len() == 1 {
                if !pipefail_ok {
                    continue;
                }
                if !pipefail_set {
                    inserts.push((script.starts[index], PIPEFAIL.into()));
                    pipefail_set = true;
                }
            }
            let filter = match route {
                Route::Summarize(kind) => {
                    format!("summarize --store {} --pipeline", kind.name())
                }
                Route::Filter(mode) => {
                    let session = session
                        .filter(|_| store)
                        .map(|id| format!(" --session codex:{id}"))
                        .unwrap_or_default();
                    format!("filter --mode {} --pipeline{session}", mode.name())
                }
            };
            inserts.push((pipeline.last()?.end, format!("{stem}{filter}")));
        }
    }
    if inserts.is_empty() {
        return None;
    }
    let out = splice(command, inserts);
    match out.len() <= MAX_COMMAND {
        true => Some(out),
        false if session.is_some() => rewrite(command, stem, store, None),
        false => None,
    }
}

fn splice(command: &str, mut inserts: Vec<(usize, String)>) -> String {
    inserts.sort_by_key(|(at, _)| *at);
    let mut out = String::with_capacity(command.len() + 64 * inserts.len());
    let mut copied = 0;
    for (at, text) in &inserts {
        out.push_str(&command[copied..*at]);
        out.push_str(text);
        copied = *at;
    }
    out.push_str(&command[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::summarize::Kind;

    const STEM: &str = " | /opt/tessbit ";

    fn plain(command: &str) -> Option<String> {
        rewrite(command, STEM, false, None)
    }

    fn f(mode: &str) -> String {
        format!("{STEM}filter --mode {mode} --pipeline")
    }

    fn s(kind: &str) -> String {
        format!("{STEM}summarize --store {kind} --pipeline")
    }

    #[test]
    fn each_pipeline_gets_its_own_mode() {
        assert_eq!(
            plain("cd /r && git status && git diff").unwrap(),
            format!(
                "set -o pipefail; cd /r && git status{} && git diff{}",
                f("git-status"),
                f("diff")
            )
        );
        assert_eq!(
            plain(r#"cat benchmarks/README.md; find src -name "*.rs""#).unwrap(),
            format!(
                r#"cat benchmarks/README.md; set -o pipefail; find src -name "*.rs"{}"#,
                f("paths")
            )
        );
        assert_eq!(
            plain("ls -la src tests").unwrap(),
            format!("set -o pipefail; ls -la src tests{}", f("ls-long"))
        );
        assert_eq!(
            plain("timeout 60 rg -n 'a|b' src").unwrap(),
            format!(
                "set -o pipefail; timeout 60 rg -n 'a|b' src{}",
                f("matches")
            )
        );
        assert_eq!(
            plain("cargo test").unwrap(),
            format!("set -o pipefail; cargo test{}", f("logs"))
        );
    }

    #[test]
    fn piped_pipelines_get_the_filter_last_with_pipefail_off() {
        assert_eq!(
            plain(r#"grep -rn "Mode::" src | head -40; grep -rn "OutputGuard" src tests"#).unwrap(),
            format!(
                r#"grep -rn "Mode::" src | head -40{}; set -o pipefail; grep -rn "OutputGuard" src tests{}"#,
                f("matches"),
                f("matches")
            )
        );
        assert_eq!(
            plain("git status; find . | grep -v target | tail -n 30").unwrap(),
            format!(
                "git status; find . | grep -v target | tail -n 30{}",
                f("paths")
            )
        );
        for command in [
            "grep foo a.txt | head -n 2",
            "grep foo a.txt | head -n007",
            "grep foo a.txt | head -2147483647",
            "grep foo a.txt | tail -n +2",
            "grep foo a.txt | grep -v x | tail -1",
            "grep foo a.txt | head",
        ] {
            assert_eq!(
                plain(command).unwrap(),
                format!("{command}{}", f("matches")),
                "{command}"
            );
        }
        assert_eq!(
            plain("cd d && ls -la && grep -rn P . | tail -30").unwrap(),
            format!("cd d && ls -la && grep -rn P . | tail -30{}", f("matches"))
        );
        for command in [
            "grep -rn x . | grep y",
            "grep -rn x . | head -c 10",
            "grep -rn x . | head file",
            "grep -rn x . | tail -f",
            "grep -rn x . | wc -l",
            "grep -rn x . | xargs rm",
            "grep -rn x . | head -n",
            "git log -8 | head -60",
            "grep foo a.txt | head -n -1",
            "grep foo a.txt | head -0",
            "grep foo a.txt | head -n 0",
            "grep foo a.txt | head -n0",
            "grep foo a.txt | head -n 00",
            "grep foo a.txt | head -n +2",
            "grep foo a.txt | head -n 2147483648",
            "grep foo a.txt | head -99999999999999999999",
            "grep foo a.txt | tail -n 0",
            "grep foo a.txt | tail -n +0",
            "grep foo a.txt | tail -n -2",
            "grep foo a.txt | tail -+2",
            "grep foo a.txt | tail -n 9223372036854775807",
            "grep foo a.txt | tail -n 2 -n 3",
            "grep foo a.txt | tail -1 -2",
            "grep foo a.txt | head -n 1 -2",
            "grep foo a.txt | head -n",
            "grep foo a.txt | timeout abc head -n 2",
            "grep foo a.txt | grep -v x | timeout 5 tail -1",
        ] {
            assert_eq!(plain(command), None, "{command}");
        }
    }

    #[test]
    fn compound_commands_only_get_table_modes() {
        for command in [
            "cat a; cat b",
            "sed -n 1,5p a && cat b",
            "cd /tmp",
            "A=1",
            "",
            "  ",
            "\n\n",
        ] {
            assert_eq!(plain(command), None, "{command:?}");
        }
    }

    #[test]
    fn unparsable_or_state_changing_commands_are_left_alone() {
        for command in [
            "cat <<EOF\nx\nEOF",
            "grep x $(ls)",
            "grep x `ls`",
            "(grep x .)",
            "{ grep x .; }",
            "grep x . &",
            "grep x . |& head",
            "for f in a; do grep x $f; done",
            "if grep x .; then ls; fi",
            "grep x . > out",
            "grep x . >/dev/null 2>&1",
            "grep x . 2> err",
            "grep x . < in",
            "grep x . &> out",
            "grep x . 2>&10",
            "diff <(ls a) <(ls b)",
            "grep 'x .",
            "grep x \\\n .",
            "grep x . # note",
            "set -e; grep x .",
            "source env; grep x .",
            "grep x .; echo $?",
            "grep x . | head -3; echo $pipestatus",
            "grep x .; echo $status",
            "ls d && cd $_ && pwd",
            "git diff README.md && git add $_",
            "ls d && cd ${_}",
            "ls d && echo \"$_\"",
            "ls d && cd $~_",
            "ls d && cd $=_",
            "ls d && echo $^_ $#_",
            "grep x .; echo $~status",
            "grep x .; test -o pipefail",
            "grep x .; echo $SHELLOPTS",
            "grep $'\\';' q.txt \\'",
            "grep $'a' .",
            "grep x . && && ls",
            "; grep x .",
            ";",
            "grep x .; ;",
            "grep x . |",
            "grep x . &&",
            "! grep x .",
            "[[ -f a ]] && grep x .",
            "grep ${X} .",
            "\\cd /tmp",
            "'cd' /tmp",
            "command cd /tmp",
            "time cd /usr",
            &format!("grep x .{}", f("matches")),
            &format!("git diff{}", s("diff")),
        ] {
            assert_eq!(plain(command), None, "{command:?}");
        }
    }

    #[test]
    fn quoted_and_escaped_operators_stay_inside_their_word() {
        assert_eq!(
            plain("find . -name 'a;b' && ls 'x|y'").unwrap(),
            format!(
                "set -o pipefail; find . -name 'a;b'{} && ls 'x|y'{}",
                f("paths"),
                f("paths")
            )
        );
        assert_eq!(
            plain("grep -n '(a|b)' \"c;\" dir/d").unwrap(),
            format!(
                "set -o pipefail; grep -n '(a|b)' \"c;\" dir/d{}",
                f("matches")
            )
        );
    }

    #[test]
    fn codex_gets_plain_scripts_without_merged_stderr() {
        assert_eq!(
            plain("cargo test").unwrap(),
            format!("set -o pipefail; cargo test{}", f("logs"))
        );
        assert_eq!(
            plain("cd /r && rg -n 'a b' src | head -20; git diff").unwrap(),
            format!(
                "cd /r && rg -n 'a b' src | head -20{}; set -o pipefail; git diff{}",
                f("matches"),
                f("diff")
            )
        );
        assert_eq!(
            plain(r#"grep -rn "x" src"#).unwrap(),
            format!(r#"set -o pipefail; grep -rn "x" src{}"#, f("matches"))
        );
        for command in [
            "cargo test --release",
            "npm test",
            "grep -rn x src 2>&1",
            "rg -n x src | head -n 0",
            "rg -n x src | tail -n -2",
            "grep -rn x src 2>/dev/null",
            "find . -name *.rs",
            "A=1 grep x .",
            "grep \"$X\" .",
            "grep x .\nls",
            "grep a\\ b .",
        ] {
            assert_eq!(plain(command), None, "{command:?}");
        }
    }

    #[test]
    fn stored_summaries_replace_modes_only_when_storage_is_on() {
        let stored = |command: &str| rewrite(command, STEM, true, None);
        assert_eq!(
            stored("cd /r && git status && git diff").unwrap(),
            format!(
                "set -o pipefail; cd /r && git status{} && git diff{}",
                f("git-status"),
                s("diff")
            )
        );
        assert_eq!(
            stored("git diff A B | head -150; cargo test").unwrap(),
            format!(
                "git diff A B | head -150{}; set -o pipefail; cargo test{}",
                s("diff"),
                s("cargo-test")
            )
        );
        assert_eq!(
            stored("cat a; git log -5").unwrap(),
            format!("cat a; set -o pipefail; git log -5{}", s("git-log"))
        );
        assert_eq!(
            stored("cat a; ls -la").unwrap(),
            format!("cat a; set -o pipefail; ls -la{}", f("ls-long"))
        );
        assert_eq!(stored("git log --oneline; cat a"), None);
        assert_eq!(stored("git diff --stat; cat a"), None);
        assert_eq!(
            stored("cargo test").unwrap(),
            format!("set -o pipefail; cargo test{}", s("cargo-test"))
        );
        assert_eq!(
            stored("cd /r && git diff HEAD").unwrap(),
            format!("set -o pipefail; cd /r && git diff HEAD{}", s("diff"))
        );
        assert_eq!(stored("cargo test 2>&1"), None);
        assert_eq!(
            plain("cd /r && git diff").unwrap(),
            format!("set -o pipefail; cd /r && git diff{}", f("diff"))
        );
    }

    #[test]
    fn stored_filters_carry_the_session() {
        let session = |command: &str, store| rewrite(command, STEM, store, Some("s1"));
        assert_eq!(
            session("cd /r && grep -n x a | head -3", true).unwrap(),
            format!(
                "cd /r && grep -n x a | head -3{} --session codex:s1",
                f("matches")
            )
        );
        assert_eq!(
            session("rg -n x src", true).unwrap(),
            format!(
                "set -o pipefail; rg -n x src{} --session codex:s1",
                f("matches")
            )
        );
        assert_eq!(
            session("git diff", true).unwrap(),
            format!("set -o pipefail; git diff{}", s("diff"))
        );
        assert_eq!(session("rg -n x src", false), plain("rg -n x src"));
        let huge = format!("ls {}", "a".repeat(MAX_COMMAND - 80));
        assert_eq!(
            session(&huge, true).unwrap(),
            rewrite(&huge, STEM, true, None).unwrap()
        );
    }

    #[test]
    fn rewritten_commands_are_the_original_with_only_filter_stages_added() {
        let mut checked = 0;
        for command in [
            "ls -la",
            "ls -la | head -3",
            "echo hi && ls -la",
            "echo hi; ls -la",
            "ls -la; echo hi",
            "ls -la || git status",
            "git log -3",
            "echo hi && git log -3",
            "grep -rn 'a b' src | grep -v x | tail -n 5; git diff; find . -name x",
            "cargo test",
            "timeout 5 ls -la",
        ] {
            for (store, session) in [
                (false, None),
                (false, Some("s1")),
                (true, None),
                (true, Some("s1/a1")),
            ] {
                let Some(out) = rewrite(command, STEM, store, session) else {
                    continue;
                };
                assert!(splits(&out.replace(PIPEFAIL, "")), "{out}");
                let mut left = out.replace(PIPEFAIL, "");
                while let Some(at) = left.find(STEM) {
                    let tail = &left[at..];
                    let end = ["; ", " && ", " || "]
                        .iter()
                        .filter_map(|operator| tail.find(operator))
                        .min()
                        .unwrap_or(tail.len());
                    left.replace_range(at..at + end, "");
                }
                assert_eq!(left, command, "{out}");
                checked += 1;
            }
        }
        assert!(checked >= 30, "{checked}");
    }

    #[test]
    fn recall_is_left_alone_only_when_storage_is_on() {
        for command in [
            "./tessbit recall orig_20df74c78bf3 && ls",
            "cd /r && ls && /usr/local/bin/tessbit recall orig_20df74c78bf3",
        ] {
            assert_eq!(rewrite(command, STEM, true, None), None, "{command:?}");
            assert!(plain(command).is_some(), "{command:?}");
        }
        for command in [
            "rg -n tessbit recall src",
            "./mytessbit recall orig_x && ls",
        ] {
            assert!(rewrite(command, STEM, true, None).is_some(), "{command:?}");
            assert!(plain(command).is_some(), "{command:?}");
        }
    }

    #[test]
    fn every_summary_a_hook_writes_parses_back_to_its_kind() {
        let routed = [
            ("cargo build", Kind::CargoBuild),
            ("cargo check", Kind::CargoBuild),
            ("cargo clippy", Kind::CargoBuild),
            ("cargo test", Kind::CargoTest),
            ("pytest", Kind::Pytest),
            ("python -m pytest", Kind::Pytest),
            ("git diff", Kind::Diff),
            ("vitest", Kind::Vitest),
            ("tsc", Kind::Tsc),
            ("gh pr list", Kind::GhList),
            ("gh issue list", Kind::GhList),
            ("gh pr checks", Kind::GhChecks),
            ("git log", Kind::GitLog),
            ("git show", Kind::GitShow),
            ("jest", Kind::Jest),
        ];
        for (command, kind) in &routed {
            let line = rewrite(command, STEM, true, None).unwrap();
            let (_, summary) = line.split_once(" summarize --store ").expect(command);
            let name = summary.strip_suffix(" --pipeline").unwrap();
            assert_eq!(Kind::parse(name).as_ref(), Some(kind), "{command}");
        }
        let unrouted: Vec<_> = Kind::ALL
            .into_iter()
            .filter(|kind| !routed.iter().any(|(_, routed)| routed == kind))
            .collect();
        assert_eq!(unrouted, [Kind::Logs, Kind::Json]);
    }

    #[test]
    fn long_rewrites_are_skipped() {
        assert_eq!(
            plain(&format!("grep -rn {} .", "x".repeat(MAX_COMMAND))),
            None
        );
    }
}
