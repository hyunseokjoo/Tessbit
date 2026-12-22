use super::Agent;
use super::shell::{Stage, program};
use crate::summarize::Kind;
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

pub(super) enum Route {
    Summarize(Kind),
    Filter(Mode),
}

pub(super) fn route(pipeline: &[Stage], single: bool, agent: Agent, store: bool) -> Option<Route> {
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
    if store && let Some(kind) = summary(&words) {
        return Some(Route::Summarize(kind));
    }
    let mode = mode(&words).or(match agent {
        _ if !single => None,
        Agent::Claude => Some(Mode::Logs),
        Agent::Codex => (words == ["cargo", "test"]).then_some(Mode::Logs),
    })?;
    Some(Route::Filter(mode))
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

fn mode(words: &[&str]) -> Option<Mode> {
    let (program, args) = words.split_first()?;
    match program.rsplit('/').next()? {
        "grep" | "egrep" | "fgrep" | "rg" => search(args),
        "find" | "fd" | "fdfind" | "tree" => Some(Mode::Paths),
        "ls" if short_flags(args).any(|c| matches!(c, 'l' | 'n' | 'g' | 'o')) => Some(Mode::LsLong),
        "ls" => Some(Mode::Paths),
        "wc" => Some(Mode::Wc),
        "git" => {
            let (sub, rest) = git(args)?;
            let has = |prefix: &str| rest.iter().any(|a| a.starts_with(prefix));
            match sub {
                "grep" => search(rest),
                "ls-files" => Some(Mode::Paths),
                "diff" if has("--name-only") => Some(Mode::Paths),
                "diff" if patch(rest) => Some(Mode::Diff),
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

fn summary(words: &[&str]) -> Option<Kind> {
    let (program, args) = words.split_first()?;
    let (program, args) = match program.rsplit('/').next()? {
        "npx" => args.split_first()?,
        _ => (program, args),
    };
    let sub = |index: usize, name: &str| args.get(index) == Some(&name);
    Some(match program.rsplit('/').next()? {
        "cargo" if sub(0, "test") => Kind::CargoTest,
        "cargo" if sub(0, "build") || sub(0, "check") || sub(0, "clippy") => Kind::CargoBuild,
        "pytest" => Kind::Pytest,
        "python" | "python3" if sub(0, "-m") && sub(1, "pytest") => Kind::Pytest,
        "vitest" => Kind::Vitest,
        "jest" => Kind::Jest,
        "tsc" => Kind::Tsc,
        "gh" if (sub(0, "pr") || sub(0, "issue")) && sub(1, "list") => Kind::GhList,
        "gh" if sub(0, "pr") && sub(1, "checks") => Kind::GhChecks,
        "git" => {
            let (sub, rest) = git(args)?;
            let has = |prefix: &str| rest.iter().any(|a| a.starts_with(prefix));
            match sub {
                "diff" if !has("--name-only") && patch(rest) => Kind::Diff,
                "show" => Kind::GitShow,
                "log" if !has("--oneline") && !has("--format") && !has("--pretty") => Kind::GitLog,
                _ => return None,
            }
        }
        _ => return None,
    })
}

fn git<'a, 'b>(args: &'b [&'a str]) -> Option<(&'a str, &'b [&'a str])> {
    let mut args = args;
    while let Some((first, rest)) = args.split_first().filter(|(f, _)| f.starts_with('-')) {
        args = if matches!(*first, "-C" | "-c") {
            rest.get(1..)?
        } else {
            rest
        };
    }
    let (sub, rest) = args.split_first()?;
    Some((sub, rest))
}

fn patch(args: &[&str]) -> bool {
    !args.iter().any(|a| {
        ["--stat", "--numstat", "--name-status"]
            .iter()
            .any(|p| a.starts_with(p))
    })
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn summary_table() {
        for (words, expected) in [
            (&["git", "diff", "A", "B"][..], Some(Kind::Diff)),
            (&["git", "-C", "d", "show", "HEAD"], Some(Kind::GitShow)),
            (&["git", "log", "-3"], Some(Kind::GitLog)),
            (&["git", "log", "--format=%H"], None),
            (&["git", "log", "--pretty=oneline"], None),
            (&["git", "diff", "--name-only"], None),
            (&["git", "diff", "--numstat"], None),
            (&["git", "status"], None),
            (&["cargo", "test", "-q"], Some(Kind::CargoTest)),
            (&["cargo", "clippy"], Some(Kind::CargoBuild)),
            (&["cargo", "run"], None),
            (&["pytest", "-q"], Some(Kind::Pytest)),
            (&["python3", "-m", "pytest"], Some(Kind::Pytest)),
            (&["python3", "-m", "http.server"], None),
            (&["npx", "vitest", "run"], Some(Kind::Vitest)),
            (&["npx", "jest"], Some(Kind::Jest)),
            (&["/usr/local/bin/tsc", "--noEmit"], Some(Kind::Tsc)),
            (&["gh", "pr", "list"], Some(Kind::GhList)),
            (&["gh", "pr", "checks", "210"], Some(Kind::GhChecks)),
            (&["gh", "pr", "view", "1"], None),
            (&["npx"], None),
            (&["grep", "-rn", "x"], None),
        ] {
            assert_eq!(summary(words), expected, "{words:?}");
        }
    }
}
