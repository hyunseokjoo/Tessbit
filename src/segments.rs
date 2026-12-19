use tessbit::Mode;

const SHELL_BUILTINS: &[&str] = &[
    ".",
    "alias",
    "bg",
    "builtin",
    "cd",
    "chdir",
    "command",
    "declare",
    "dirs",
    "disown",
    "emulate",
    "eval",
    "exec",
    "exit",
    "export",
    "fg",
    "hash",
    "history",
    "jobs",
    "local",
    "logout",
    "nocorrect",
    "noglob",
    "popd",
    "pushd",
    "read",
    "readonly",
    "return",
    "set",
    "setopt",
    "shift",
    "shopt",
    "source",
    "trap",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "unsetopt",
    "wait",
];

const SHELL_STATE: &[&str] = &[
    ".", "emulate", "eval", "set", "setopt", "shopt", "source", "unsetopt",
];

const RESERVED: &[&str] = &[
    "!", "[[", "]]", "{", "}", "case", "coproc", "do", "done", "elif", "else", "esac", "fi", "for",
    "foreach", "function", "if", "repeat", "select", "then", "until", "while",
];

const PIPEFAIL: &str = "set -o pipefail; ";

const MAX_COMMAND: usize = 10_000;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Agent {
    Claude,
    Codex,
}

pub(crate) fn filter_stem(exe: &std::path::Path) -> Option<String> {
    Some(format!(
        " | {} filter --mode ",
        crate::hook_claude::shell_path(exe)?
    ))
}

pub(crate) fn rewrite(command: &str, stem: &str, agent: Agent) -> Option<String> {
    let lower = command.to_ascii_lowercase();
    if command.contains(stem.trim_start())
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
            let Some(mode) = pipeline_mode(pipeline, single, agent) else {
                continue;
            };
            let last = pipeline.last()?;
            let filter = format!("{stem}{} --pipeline", mode.name());
            if pipeline.len() > 1 {
                inserts.push((last.end, filter));
            } else if pipefail_ok {
                if !pipefail_set {
                    inserts.push((script.starts[index], PIPEFAIL.into()));
                    pipefail_set = true;
                }
                let merge = agent == Agent::Claude && !last.redirected;
                inserts.push((
                    last.end,
                    format!("{}{filter}", if merge { " 2>&1" } else { "" }),
                ));
            }
        }
    }
    if inserts.is_empty() {
        return None;
    }
    inserts.sort_by_key(|(at, _)| *at);
    let mut out = String::with_capacity(command.len() + 64 * inserts.len());
    let mut copied = 0;
    for (at, text) in &inserts {
        out.push_str(&command[copied..*at]);
        out.push_str(text);
        copied = *at;
    }
    out.push_str(command[copied..].trim_end());
    (out.len() <= MAX_COMMAND).then_some(out)
}

fn pipeline_mode(pipeline: &[Stage], single: bool, agent: Agent) -> Option<Mode> {
    let (first, rest) = pipeline.split_first()?;
    let (name, args) = program(&first.words)?;
    if SHELL_BUILTINS.contains(&name) {
        return None;
    }
    if let Some((last, middle)) = rest.split_last() {
        let line_tool = |stage: &Stage, tools: &[&str]| {
            stage.words.split_first().is_some_and(|(p, a)| {
                tools.contains(p) && (*p == "grep" || line_count(*p == "tail", a))
            })
        };
        if !line_tool(last, &["head", "tail"])
            || !middle
                .iter()
                .all(|s| line_tool(s, &["grep", "head", "tail"]))
        {
            return None;
        }
    }
    let words: Vec<&str> = std::iter::once(name).chain(args.iter().copied()).collect();
    mode(&words).or(match agent {
        _ if !single => None,
        Agent::Claude => Some(Mode::Logs),
        Agent::Codex => (words == ["cargo", "test"]).then_some(Mode::Logs),
    })
}

fn line_count(tail: bool, args: &[&str]) -> bool {
    let positive =
        |s: &str| s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<i32>().is_ok_and(|n| n > 0);
    let count = |s: &str| positive(s) || tail && s.strip_prefix('+').is_some_and(positive);
    match args {
        [] => true,
        ["-n", n] => count(n),
        [arg] => match arg.strip_prefix("-n") {
            Some(n) if !n.is_empty() => count(n),
            _ => arg.strip_prefix('-').is_some_and(positive),
        },
        _ => false,
    }
}

fn program<'a, 'b>(words: &'b [&'a str]) -> Option<(&'a str, &'b [&'a str])> {
    let mut words = words;
    loop {
        let (&first, rest) = words.split_first()?;
        let assignment = first.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
        let next_is_program = rest.first().is_some_and(|w| !w.starts_with('-'));
        words = match first {
            _ if assignment => rest,
            "time" | "nohup" | "nice" if next_is_program => rest,
            "timeout" if next_is_program => rest.get(1..)?,
            _ => break,
        };
    }
    let (&name, args) = words.split_first()?;
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./+-@%:,".contains(c))
        .then_some((name, args))
}

pub(crate) fn mode(words: &[&str]) -> Option<Mode> {
    let (program, args) = words.split_first()?;
    match program.rsplit('/').next()? {
        "grep" | "egrep" | "fgrep" | "rg" => search(args),
        "find" | "fd" | "fdfind" | "tree" => Some(Mode::Paths),
        "ls" if short_flags(args).any(|c| matches!(c, 'l' | 'n' | 'g' | 'o')) => Some(Mode::LsLong),
        "ls" => Some(Mode::Paths),
        "wc" => Some(Mode::Wc),
        "git" => {
            let mut args = args;
            while let Some((first, rest)) = args.split_first().filter(|(f, _)| f.starts_with('-')) {
                args = if matches!(*first, "-C" | "-c") {
                    rest.get(1..)?
                } else {
                    rest
                };
            }
            let (sub, rest) = args.split_first()?;
            let has = |prefix: &str| rest.iter().any(|a| a.starts_with(prefix));
            match *sub {
                "grep" => search(rest),
                "ls-files" => Some(Mode::Paths),
                "diff" if has("--name-only") => Some(Mode::Paths),
                "diff" if !has("--stat") && !has("--numstat") && !has("--name-status") => {
                    Some(Mode::Diff)
                }
                "status" if !has("-s") && !has("--short") && !has("--porcelain") => {
                    Some(Mode::GitStatus)
                }
                "branch" => Some(Mode::GitBranch),
                _ => None,
            }
        }
        _ => None,
    }
}

fn short_flags<'a>(args: &'a [&str]) -> impl Iterator<Item = char> + 'a {
    args.iter()
        .take_while(|a| **a != "--")
        .filter(|a| a.starts_with('-') && !a.starts_with("--"))
        .flat_map(|a| a[1..].chars())
}

fn search(args: &[&str]) -> Option<Mode> {
    let long = |names: &[&str]| {
        args.iter()
            .take_while(|a| **a != "--")
            .any(|a| names.contains(a))
    };
    if long(&[
        "--count",
        "--count-matches",
        "--only-matching",
        "--json",
        "--null",
        "--quiet",
        "--vimgrep",
    ]) || short_flags(args).any(|c| matches!(c, 'c' | 'o' | 'q' | 'Z' | 'z' | '0'))
    {
        return None;
    }
    let files = long(&["--files", "--files-with-matches", "--files-without-match"])
        || short_flags(args).any(|c| matches!(c, 'l' | 'L'));
    Some(if files { Mode::Paths } else { Mode::Matches })
}

struct Stage<'a> {
    words: Vec<&'a str>,
    redirected: bool,
    start: usize,
    end: usize,
}

struct Script<'a> {
    lists: Vec<Vec<Vec<Stage<'a>>>>,
    starts: Vec<usize>,
    plain: bool,
}

enum Token<'a> {
    Word(&'a str, usize),
    Redirect(usize),
    End(bool),
    AndOr,
    Pipe,
}

fn parse(command: &str) -> Option<Script<'_>> {
    let mut plain = true;
    let tokens = tokenize(command, &mut plain)?;
    let mut script = Script {
        lists: Vec::new(),
        starts: Vec::new(),
        plain,
    };
    let (mut list, mut pipeline) = (Vec::new(), Vec::new());
    let mut stage: Option<Stage> = None;
    for token in tokens {
        match token {
            Token::Word(word, at) => {
                let stage = stage.get_or_insert(Stage {
                    words: Vec::new(),
                    redirected: false,
                    start: at,
                    end: at,
                });
                if stage.words.is_empty() && RESERVED.contains(&word) {
                    return None;
                }
                script.plain &= program(&stage.words).is_some() || !word.contains('=');
                stage.words.push(word);
                stage.end = at + word.len();
            }
            Token::Redirect(at) => {
                let stage = stage.as_mut()?;
                stage.redirected = true;
                stage.end = at;
            }
            Token::Pipe | Token::AndOr | Token::End(_) => {
                match stage.take() {
                    Some(done) if !done.words.is_empty() => pipeline.push(done),
                    Some(_) => return None,
                    None if matches!(token, Token::End(false))
                        && pipeline.is_empty()
                        && list.is_empty() =>
                    {
                        continue;
                    }
                    None => return None,
                }
                if matches!(token, Token::Pipe) {
                    continue;
                }
                list.push(std::mem::take(&mut pipeline));
                if matches!(token, Token::End(_)) {
                    script.starts.push(list[0][0].start);
                    script.lists.push(std::mem::take(&mut list));
                }
            }
        }
    }
    match stage {
        Some(done) => pipeline.push(done),
        None if !pipeline.is_empty() || !list.is_empty() => return None,
        None => {}
    }
    if !pipeline.is_empty() {
        list.push(pipeline);
        script.starts.push(list[0][0].start);
        script.lists.push(list);
    }
    (!script.lists.is_empty()).then_some(script)
}

fn tokenize<'a>(command: &'a str, plain: &mut bool) -> Option<Vec<Token<'a>>> {
    let bytes = command.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let next = bytes.get(i + 1).copied();
        match b {
            b' ' | b'\t' => i += 1,
            b';' if next == Some(b';') => return None,
            b'\n' | b';' => {
                *plain &= b == b';';
                tokens.push(Token::End(b == b';'));
                i += 1;
            }
            b'&' | b'|' if next == Some(b) => {
                tokens.push(Token::AndOr);
                i += 2;
            }
            b'|' if next != Some(b'&') => {
                tokens.push(Token::Pipe);
                i += 1;
            }
            b'&' | b'|' | b'<' | b'>' | b'(' | b')' | b'`' | b'#' => return None,
            _ => {
                let end = word(command, i, plain)?;
                let rest = &command[end..];
                if &command[i..end] == "2" && rest.starts_with('>') {
                    let len = ["2>&1", "2>/dev/null"].into_iter().find(|r| {
                        command[i..].starts_with(r)
                            && command[i + r.len()..].starts_with([' ', '\t', '\n', ';', '&', '|'])
                            || &command[i..] == *r
                    })?;
                    *plain = false;
                    i += len.len();
                    tokens.push(Token::Redirect(i));
                    continue;
                }
                tokens.push(Token::Word(&command[i..end], i));
                i = end;
            }
        }
    }
    Some(tokens)
}

fn word(command: &str, start: usize, plain: &mut bool) -> Option<usize> {
    let bytes = command.as_bytes();
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        match b {
            b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')' => break,
            b'`' => return None,
            b'$' if matches!(bytes.get(i + 1), Some(b'(' | b'{' | b'\'')) => return None,
            b'\\' => {
                if matches!(bytes.get(i + 1), None | Some(b'\n')) {
                    return None;
                }
                *plain = false;
                i += 1;
            }
            b'\'' => i += 1 + command[i + 1..].find('\'')?,
            b'"' => loop {
                i += 1;
                match *bytes.get(i)? {
                    b'"' => break,
                    b'`' => return None,
                    b'$' if matches!(bytes.get(i + 1), Some(b'(' | b'{')) => return None,
                    b'$' => *plain = false,
                    b'\\' => {
                        *plain = false;
                        i += 1;
                    }
                    _ => {}
                }
            },
            b'{' | b'}' | b'*' | b'?' | b'[' | b']' | b'~' | b'^' | b'$' | b'#' => *plain = false,
            b'=' if i == start => *plain = false,
            _ => {}
        }
        i += 1;
    }
    Some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEM: &str = " | /opt/tessbit filter --mode ";

    fn claude(command: &str) -> Option<String> {
        rewrite(command, STEM, Agent::Claude)
    }

    fn codex(command: &str) -> Option<String> {
        rewrite(command, STEM, Agent::Codex)
    }

    fn f(mode: &str) -> String {
        format!("{STEM}{mode} --pipeline")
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
    fn mode_table() {
        for (words, expected) in [
            (&["grep", "-rn", "x", "src"][..], Some(Mode::Matches)),
            (&["rg", "--files"], Some(Mode::Paths)),
            (&["grep", "-rl", "x"], Some(Mode::Paths)),
            (&["grep", "-c", "x"], None),
            (&["rg", "--json", "x"], None),
            (&["git", "-C", "d", "grep", "-n", "x"], Some(Mode::Matches)),
            (&["git", "--no-pager", "diff", "A", "B"], Some(Mode::Diff)),
            (&["git", "diff", "--stat"], None),
            (&["git", "diff", "--name-only"], Some(Mode::Paths)),
            (&["git", "status", "--short"], None),
            (&["git", "status"], Some(Mode::GitStatus)),
            (&["git", "branch", "-a"], Some(Mode::GitBranch)),
            (&["git", "log"], None),
            (&["/usr/bin/find", "."], Some(Mode::Paths)),
            (&["ls", "-1"], Some(Mode::Paths)),
            (&["ls", "-al"], Some(Mode::LsLong)),
            (&["wc", "-l", "a", "b"], Some(Mode::Wc)),
            (&["cat", "a"], None),
        ] {
            assert_eq!(mode(words), expected, "{words:?}");
        }
    }

    #[test]
    fn long_rewrites_are_skipped() {
        assert_eq!(
            claude(&format!("grep -rn {} .", "x".repeat(MAX_COMMAND))),
            None
        );
    }
}
