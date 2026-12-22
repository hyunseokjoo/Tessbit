use super::Agent;
use super::route::{Route, route};
use super::shared::quote;
use super::shell::{parse, program};
use tessbit::MAX_LABEL;

const SHELL_STATE: &[&str] = &[
    ".", "emulate", "eval", "set", "setopt", "shopt", "source", "unsetopt",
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

pub(crate) fn rewrite(
    command: &str,
    stem: &str,
    agent: Agent,
    store: bool,
    session: Option<&str>,
) -> Option<String> {
    let lower = command.to_ascii_lowercase();
    if command.contains(stem.trim_start())
        || (store && recalls(command))
        || command.split('$').skip(1).any(|rest| {
            let rest = rest.trim_start_matches(['=', '~', '^', '#', '+']);
            ["?", "_", "status"]
                .iter()
                .any(|name| rest.starts_with(name))
        })
        || ["pipestatus", "pipefail", "shellopts"]
            .iter()
            .any(|name| lower.contains(name))
    {
        return None;
    }
    let script = parse(command)?;
    if agent == Agent::Codex && !script.plain {
        return None;
    }
    let stages = || script.lists.iter().flatten().flatten();
    if stages().any(|stage| program(&stage.words).is_some_and(|(p, _)| SHELL_STATE.contains(&p))) {
        return None;
    }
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
            let Some(route) = route(pipeline, single, agent, store) else {
                continue;
            };
            let (start, last) = (pipeline[0].start, pipeline.last()?);
            let merge = if pipeline.len() > 1 {
                ""
            } else if pipefail_ok {
                if !pipefail_set {
                    inserts.push((script.starts[index], PIPEFAIL.into()));
                    pipefail_set = true;
                }
                match agent {
                    Agent::Claude if !last.redirected => " 2>&1",
                    _ => "",
                }
            } else {
                continue;
            };
            let filter = match route {
                Route::Summarize(kind) => {
                    format!("summarize --store {} --pipeline", kind.name())
                }
                Route::Filter(mode) => {
                    let flags = session
                        .filter(|_| store)
                        .map(|id| session_flags(agent, id, &command[start..last.end]))
                        .unwrap_or_default();
                    format!("filter --mode {} --pipeline{flags}", mode.name())
                }
            };
            inserts.push((last.end, format!("{merge}{stem}{filter}")));
        }
    }
    if inserts.is_empty() {
        return None;
    }
    let out = splice(command, inserts);
    match out.len() <= MAX_COMMAND {
        true => Some(out),
        false if session.is_some() => rewrite(command, stem, agent, store, None),
        false => None,
    }
}

fn session_flags(agent: Agent, id: &str, pipeline: &str) -> String {
    let session = format!(" --session {}:{id}", agent.name());
    match agent {
        Agent::Claude => {
            let mut end = pipeline.len().min(MAX_LABEL);
            while !pipeline.is_char_boundary(end) {
                end -= 1;
            }
            format!("{session} --label {}", quote(&pipeline[..end]))
        }
        Agent::Codex => session,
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
    out.push_str(command[copied..].trim_end());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::summarize::Kind;

    const STEM: &str = " | /opt/tessbit ";

    fn claude(command: &str) -> Option<String> {
        rewrite(command, STEM, Agent::Claude, false, None)
    }

    fn codex(command: &str) -> Option<String> {
        rewrite(command, STEM, Agent::Codex, false, None)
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
            claude("cd /r && git status && git diff").unwrap(),
            format!(
                "set -o pipefail; cd /r && git status 2>&1{} && git diff 2>&1{}",
                f("git-status"),
                f("diff")
            )
        );
        assert_eq!(
            claude(r#"cat benchmarks/README.md; find src -name "*.rs""#).unwrap(),
            format!(
                r#"cat benchmarks/README.md; set -o pipefail; find src -name "*.rs" 2>&1{}"#,
                f("paths")
            )
        );
        assert_eq!(
            claude("ls -la src tests").unwrap(),
            format!("set -o pipefail; ls -la src tests 2>&1{}", f("ls-long"))
        );
        assert_eq!(
            claude("timeout 60 rg -n 'a|b' src 2>/dev/null\n").unwrap(),
            format!(
                "set -o pipefail; timeout 60 rg -n 'a|b' src 2>/dev/null{}",
                f("matches")
            )
        );
        assert_eq!(
            claude("cargo test 2>&1").unwrap(),
            format!("set -o pipefail; cargo test 2>&1{}", f("logs"))
        );
    }

    #[test]
    fn piped_pipelines_get_the_filter_last_with_pipefail_off() {
        assert_eq!(
            claude(r#"grep -rn "Mode::" src | head -40; grep -rn "OutputGuard" src tests"#)
                .unwrap(),
            format!(
                r#"grep -rn "Mode::" src | head -40{}; set -o pipefail; grep -rn "OutputGuard" src tests 2>&1{}"#,
                f("matches"),
                f("matches")
            )
        );
        assert_eq!(
            claude("git status; find . | grep -v target | tail -n 30").unwrap(),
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
                claude(command).unwrap(),
                format!("{command}{}", f("matches")),
                "{command}"
            );
        }
        assert_eq!(
            claude("cd d && ls -la && grep -rn P . | tail -30").unwrap(),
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
            assert_eq!(claude(command), None, "{command}");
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
            assert_eq!(claude(command), None, "{command:?}");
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
            assert_eq!(claude(command), None, "{command:?}");
        }
    }

    #[test]
    fn quoted_and_escaped_operators_stay_inside_their_word() {
        assert_eq!(
            claude(r#"find . -name '*.rs' -exec grep -l "a;b" {} \; && ls"#).unwrap(),
            format!(
                r#"set -o pipefail; find . -name '*.rs' -exec grep -l "a;b" {{}} \; 2>&1{} && ls 2>&1{}"#,
                f("paths"),
                f("paths")
            )
        );
        assert_eq!(
            claude("grep -n 'é|ü' \"ö;\" dir/ü").unwrap(),
            format!(
                "set -o pipefail; grep -n 'é|ü' \"ö;\" dir/ü 2>&1{}",
                f("matches")
            )
        );
    }

    #[test]
    fn codex_gets_plain_scripts_without_merged_stderr() {
        assert_eq!(
            codex("cargo test").unwrap(),
            format!("set -o pipefail; cargo test{}", f("logs"))
        );
        assert_eq!(
            codex("cd /r && rg -n 'a b' src | head -20; git diff").unwrap(),
            format!(
                "cd /r && rg -n 'a b' src | head -20{}; set -o pipefail; git diff{}",
                f("matches"),
                f("diff")
            )
        );
        assert_eq!(
            codex(r#"grep -rn "x" src"#).unwrap(),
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
            assert_eq!(codex(command), None, "{command:?}");
        }
    }

    #[test]
    fn stored_summaries_replace_modes_only_when_storage_is_on() {
        let stored = |command: &str, agent| rewrite(command, STEM, agent, true, None);
        assert_eq!(
            stored("cd /r && git status && git diff", Agent::Claude).unwrap(),
            format!(
                "set -o pipefail; cd /r && git status 2>&1{} && git diff 2>&1{}",
                f("git-status"),
                s("diff")
            )
        );
        assert_eq!(
            stored("git diff A B | head -150; cargo test", Agent::Claude).unwrap(),
            format!(
                "git diff A B | head -150{}; set -o pipefail; cargo test 2>&1{}",
                s("diff"),
                s("cargo-test")
            )
        );
        assert_eq!(
            stored("cat a; git log -5", Agent::Claude).unwrap(),
            format!("cat a; set -o pipefail; git log -5 2>&1{}", s("git-log"))
        );
        assert_eq!(
            stored("cat a; ls -la", Agent::Claude).unwrap(),
            format!("cat a; set -o pipefail; ls -la 2>&1{}", f("ls-long"))
        );
        assert_eq!(stored("git log --oneline; cat a", Agent::Claude), None);
        assert_eq!(stored("git diff --stat; cat a", Agent::Claude), None);
        assert_eq!(
            stored("cargo test", Agent::Codex).unwrap(),
            format!("set -o pipefail; cargo test{}", s("cargo-test"))
        );
        assert_eq!(
            stored("cd /r && git diff HEAD", Agent::Codex).unwrap(),
            format!("set -o pipefail; cd /r && git diff HEAD{}", s("diff"))
        );
        assert_eq!(stored("cargo test 2>&1", Agent::Codex), None);
        assert_eq!(
            claude("cd /r && git diff").unwrap(),
            format!("set -o pipefail; cd /r && git diff 2>&1{}", f("diff"))
        );
    }

    #[test]
    fn stored_filters_carry_the_session_and_the_pipeline_as_a_label() {
        let session =
            |command: &str, agent, store| rewrite(command, STEM, agent, store, Some("s1"));
        assert_eq!(
            session("sed -n '1,9p' F", Agent::Claude, true).unwrap(),
            format!(
                r"set -o pipefail; sed -n '1,9p' F 2>&1{} --session claude:s1 --label 'sed -n '\''1,9p'\'' F'",
                f("logs")
            )
        );
        assert_eq!(
            session("cd /r && grep -n x a | head -3", Agent::Claude, true).unwrap(),
            format!(
                "cd /r && grep -n x a | head -3{} --session claude:s1 --label 'grep -n x a | head -3'",
                f("matches")
            )
        );
        assert_eq!(
            session("git diff", Agent::Claude, true).unwrap(),
            format!("set -o pipefail; git diff 2>&1{}", s("diff"))
        );
        assert_eq!(session("cat F", Agent::Claude, false), claude("cat F"));
        assert_eq!(
            session("cargo test", Agent::Codex, true).unwrap(),
            format!("set -o pipefail; cargo test{}", s("cargo-test"))
        );
        assert_eq!(
            session("rg -n x src", Agent::Codex, true).unwrap(),
            format!(
                "set -o pipefail; rg -n x src{} --session codex:s1",
                f("matches")
            )
        );
        let long = format!("cat {}", "a".repeat(200));
        let label = session(&long, Agent::Claude, true).unwrap();
        assert!(
            label.ends_with(&format!(" --label '{}'", &long[..120])),
            "{label}"
        );
        let huge = format!("cat {}", "a".repeat(MAX_COMMAND - 80));
        assert_eq!(
            session(&huge, Agent::Claude, true),
            rewrite(&huge, STEM, Agent::Claude, true, None)
        );
    }

    #[test]
    fn rewritten_commands_stay_plain_segments_that_keep_every_original_one() {
        let words = |command: &str, plain: bool| -> Vec<Vec<String>> {
            let script = parse(command).unwrap_or_else(|| panic!("{command}"));
            assert!(script.plain || !plain, "{command}");
            let stages = script.lists.iter().flatten().flatten();
            stages
                .map(|stage| stage.words.iter().map(|w| w.to_string()).collect())
                .collect()
        };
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
            "time ls -la",
            "sed -n '1,9p' F",
            "git status 2>&1",
        ] {
            for agent in [Agent::Claude, Agent::Codex] {
                for (store, session) in [
                    (false, None),
                    (false, Some("s1")),
                    (true, None),
                    (true, Some("s1/a1")),
                ] {
                    let Some(out) = rewrite(command, STEM, agent, store, session) else {
                        continue;
                    };
                    let codex = agent == Agent::Codex;
                    let mut kept = words(&out, codex);
                    kept.retain(|w| w[0] != "/opt/tessbit" && w[..] != ["set", "-o", "pipefail"]);
                    assert_eq!(kept, words(command, codex), "{out}");
                    checked += 1;
                }
            }
        }
        assert!(checked >= 80, "{checked}");
    }

    #[test]
    fn recall_is_left_alone_only_when_storage_is_on() {
        for command in [
            "tessbit recall orig_20df74c78bf3",
            "cd /r && /usr/local/bin/tessbit recall orig_20df74c78bf3 | head -40",
        ] {
            assert_eq!(
                rewrite(command, STEM, Agent::Claude, true, None),
                None,
                "{command:?}"
            );
        }
        assert!(claude("tessbit recall orig_20df74c78bf3").is_some());
        for command in ["rg -n tessbit recall src", "mytessbit recall orig_x"] {
            assert!(
                rewrite(command, STEM, Agent::Claude, true, None).is_some(),
                "{command:?}"
            );
            assert!(claude(command).is_some(), "{command:?}");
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
        for agent in [Agent::Claude, Agent::Codex] {
            for (command, kind) in &routed {
                let line = rewrite(command, STEM, agent, true, None).unwrap();
                let (_, summary) = line.split_once(" summarize --store ").expect(command);
                let name = summary.strip_suffix(" --pipeline").unwrap();
                assert_eq!(Kind::parse(name).as_ref(), Some(kind), "{command}");
            }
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
            claude(&format!("grep -rn {} .", "x".repeat(MAX_COMMAND))),
            None
        );
    }
}
