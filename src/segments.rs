//! Splits an agent's Bash command at `;`, newlines, `&&`, `||` and `|`, and
//! pipes each pipeline whose program has a lossless filter through
//! `tessbit filter` (#229).
//!
//! Every original pipeline keeps its exact text; the rewrite only appends a
//! filter stage after a pipeline and inserts one `set -o pipefail; ` before a
//! list, so each original command is still its own subcommand for the agent's
//! permission rules. Anything outside that grammar (heredocs, substitutions,
//! groups, subshells, loops, background jobs, comments, redirects other than
//! `2>&1` and `2>/dev/null`, unclosed quotes, line continuations) leaves the
//! whole command unchanged.
//!
//! Exit codes: a pipe-free pipeline becomes `cmd 2>&1 | filter`, which keeps
//! `cmd`'s status only under pipefail. A pipeline that already has a pipe must
//! keep pipefail off, or `git log | head` would exit 141 once `head` closes
//! early. Turning pipefail off again (`set +o pipefail`) or scoping it in a
//! subshell is a subcommand no allow rule covers, and both prompt in Claude
//! Code 2.1.352, so pipefail is turned on once, before the first list after the
//! last list holding an original pipe; pipe-free pipelines up to there stay
//! unwrapped. A piped pipeline gets the filter after its last stage only when
//! that stage is `head`/`tail` with a line count and any stages between are
//! `grep`/`head`/`tail`: the filter's status 0 then stands in for `head`'s.
//!
//! Every mode used here passes input it does not recognize through unchanged,
//! so a wrong guess costs one filter run, never content.

use tessbit::Mode;

/// Builtins and precommand modifiers whose effect is lost inside a pipeline,
/// which runs them in a subshell.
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

/// Builtins that may change option or exit-status handling for later lists;
/// a command holding one is left alone.
const SHELL_STATE: &[&str] = &[
    ".", "emulate", "eval", "set", "setopt", "shopt", "source", "unsetopt",
];

/// Words that open or close a compound command the splitter would cut through.
const RESERVED: &[&str] = &[
    "!", "[[", "]]", "{", "}", "case", "coproc", "do", "done", "elif", "else", "esac", "fi", "for",
    "foreach", "function", "if", "repeat", "select", "then", "until", "while",
];

const PIPEFAIL: &str = "set -o pipefail; ";

/// Claude Code always asks for a command longer than this.
const MAX_COMMAND: usize = 10_000;

/// Which agent the rewrite is for.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Agent {
    /// Merges stderr into a pipe-free pipeline; a lone command outside the
    /// mode table still gets `logs`, as before #229.
    Claude,
    /// Only scripts Codex's exec policy can split into plain commands
    /// (codex-rs 0.179 shell-command/src/bash.rs), so no redirects and no
    /// merged stderr; a lone `cargo test` still gets `logs` (#18).
    Codex,
}

/// ` | <tessbit> filter --mode `, or `None` when `exe` is not UTF-8.
pub(crate) fn filter_stem(exe: &std::path::Path) -> Option<String> {
    Some(format!(
        " | {} filter --mode ",
        crate::hook_claude::shell_path(exe)?
    ))
}

/// The rewritten command, or `None` to leave it unchanged.
pub(crate) fn rewrite(command: &str, stem: &str, agent: Agent) -> Option<String> {
    // Already wrapped, or reads the status a filter stage would change.
    if command.contains(stem.trim_start())
        || command.contains("$?")
        || command.to_ascii_lowercase().contains("pipestatus")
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
                // Merge stderr so the filter keeps both streams in their order.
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
            program(&stage.words)
                .is_some_and(|(p, a)| tools.contains(&p) && (p == "grep" || line_count(a)))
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

/// `head`/`tail` arguments that only choose a line count (`-n 40`, `-40`,
/// `-n+5`), so the stage reads stdin and cannot fail on its own.
fn line_count(args: &[&str]) -> bool {
    let number = |s: &str| {
        let s = s.strip_prefix(['+', '-']).unwrap_or(s);
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let ok = match arg.strip_prefix("-n") {
            Some("") => args.next().is_some_and(|n| number(n)),
            Some(n) => number(n),
            None => arg.starts_with('-') && number(arg),
        };
        if !ok {
            return false;
        }
    }
    true
}

/// The program name and its arguments, after assignments and the wrappers
/// Claude Code also strips before matching rules (`timeout 60 grep …`).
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

/// The lossless filter for a command's output, chosen from its program and
/// options; `None` when no lossless mode fits. This is the decision #111 asks
/// for, limited to the programs the hook wraps.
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

/// `grep`/`rg`: file lists are paths; counts, `-o`, JSON and NUL-separated
/// output match no filter.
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
    /// Holds `2>&1` or `2>/dev/null`, the only redirects accepted.
    redirected: bool,
    start: usize,
    end: usize,
}

/// Lists (split at `;` and newlines) of pipelines (`&&`, `||`) of stages (`|`).
struct Script<'a> {
    lists: Vec<Vec<Vec<Stage<'a>>>>,
    starts: Vec<usize>,
    /// Plain words, quotes and `&& || ; |` only, which Codex's exec policy splits.
    plain: bool,
}

enum Token<'a> {
    Word(&'a str, usize),
    Redirect(usize),
    /// `;` (true) or a newline (false).
    End(bool),
    /// `&&` or `||`.
    AndOr,
    Pipe,
}

/// The command's structure, or `None` for anything outside the grammar.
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
                // Codex's parser rejects an assignment prefix (`A=1 cmd`).
                script.plain &= program(&stage.words).is_some() || !word.contains('=');
                stage.words.push(word);
                stage.end = at + word.len();
            }
            Token::Redirect(at) => {
                let stage = stage.as_mut()?; // a leading redirect is unusual; skip it
                stage.redirected = true;
                stage.end = at;
            }
            Token::Pipe | Token::AndOr | Token::End(_) => {
                match stage.take() {
                    Some(done) if !done.words.is_empty() => pipeline.push(done),
                    Some(_) => return None,
                    // Only a newline may follow nothing (`; a` and `a; ;` are syntax errors).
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
        None if !pipeline.is_empty() || !list.is_empty() => return None, // trailing `|` or `&&`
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
            // Background jobs, `&>`, `|&`, other redirects, groups, substitutions, comments.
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

/// End of the word starting at `start`, honouring quotes and escapes; `None`
/// for substitutions, unclosed quotes and line continuations. Clears `plain`
/// for anything Codex's parser would not take as a literal word.
fn word(command: &str, start: usize, plain: &mut bool) -> Option<usize> {
    let bytes = command.as_bytes();
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        match b {
            b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')' => break,
            b'`' => return None,
            b'$' if matches!(bytes.get(i + 1), Some(b'(' | b'{')) => return None,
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
        // Pipe-free pipelines before a piped one would need pipefail off again.
        assert_eq!(
            claude("git status; find . | grep -v target | tail -n 30").unwrap(),
            format!(
                "git status; find . | grep -v target | tail -n 30{}",
                f("paths")
            )
        );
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
