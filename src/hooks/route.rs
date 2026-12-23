use super::shell::{Stage, program};
use crate::summarize::Kind;
use tessbit::Mode;

const READS: &[&str] = &[
    "bat", "cat", "cat-file", "head", "less", "more", "nl", "sed", "tail",
];

const PRINTS: &[&str] = &[
    "awk", "cut", "gawk", "jq", "perl", "sort", "strings", "tac", "uniq",
];
const OPENS: &[&str] = &[
    "$(<",
    "done <",
    "open(",
    "read(",
    "read_text(",
    "readFile",
    "readlines(",
];
const SEARCHES: &[&str] = &["egrep", "fgrep", "grep", "rg"];

pub(super) enum Route {
    Summarize(Kind),
    Filter(Mode),
}

pub(super) fn route(pipeline: &[Stage], single: bool, store: bool) -> Option<Route> {
    let (first, rest) = pipeline.split_first()?;
    let (name, args) = program(&first.words)?;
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
    let mode = mode(&words).or((single && words == ["cargo", "test"]).then_some(Mode::Logs))?;
    Some(Route::Filter(mode))
}

pub(super) fn reads_file(command: &str) -> bool {
    let name = |c: char| c.is_ascii_alphanumeric() || "_-.+".contains(c);
    let mut at = 0;
    let mut git = false;
    command.split(|c| !name(c)).any(|word| {
        let before = command[..at].trim_end_matches([' ', '\t']);
        at += word.len();
        at += command[at..].chars().next().map_or(0, char::len_utf8);
        let piped = before.ends_with('|') && !before.ends_with("||");
        git |= word == "git";
        git && word == "show" || READS.contains(&word) && (!piped || matches!(word, "cat" | "nl"))
    })
}

pub(super) fn block_modes(command: &str) -> Vec<Mode> {
    let unwritten = command.replace("cat > ", "").replace("cat >> ", "");
    if reads_file(&unwritten) || OPENS.iter().any(|open| command.contains(open)) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut end = 0;
    for segment in command.split([';', '|', '&', '\n', '(', ')', '`']) {
        let before = &command[..end];
        end += segment.len() + 1;
        let piped = before.ends_with('|') && !before.ends_with("||");
        let words: Vec<&str> = segment
            .split(|c: char| c.is_whitespace() || "'\",[]{}".contains(c))
            .filter(|word| !word.is_empty())
            .collect();
        if words.contains(&"--name-only") {
            found.push(Mode::Paths);
        }
        for at in 0..words.len() {
            let name = words[at].rsplit('/').next().unwrap_or_default();
            let filters = piped && at == 0;
            if !filters && PRINTS.contains(&name) {
                return Vec::new();
            }
            let mode = mode(&words[at..]);
            if SEARCHES.contains(&name) && mode != Some(Mode::Paths) {
                match numbered(&words[at + 1..]) {
                    true => found.extend(mode),
                    false if filters || counts(&words[at + 1..]) => {}
                    false => return Vec::new(),
                }
            } else if words[at] != "git" || !words.contains(&"grep") {
                found.extend(mode);
            }
        }
    }
    [
        Mode::Diff,
        Mode::Matches,
        Mode::LsLong,
        Mode::GitStatus,
        Mode::Paths,
    ]
    .into_iter()
    .filter(|mode| found.contains(mode))
    .collect()
}

fn numbered(args: &[&str]) -> bool {
    args.contains(&"--line-number")
        || args
            .iter()
            .take_while(|arg| **arg != "--")
            .filter_map(|arg| arg.strip_prefix('-'))
            .any(|flags| {
                flags
                    .chars()
                    .take_while(|c| !"-tTgefABCmMjd".contains(*c))
                    .any(|c| c == 'n')
            })
}

fn counts(args: &[&str]) -> bool {
    ["--count", "--quiet"]
        .iter()
        .any(|long| args.contains(long))
        || short_flags(args).any(|c| matches!(c, 'c' | 'q'))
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
                "show" if !rest.iter().any(|a| !a.starts_with('-') && a.contains(':')) => {
                    Kind::GitShow
                }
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
    fn a_reader_counts_anywhere_except_as_a_filter_after_a_pipe() {
        for (command, expected) in [
            ("cat a", true),
            ("cd x && sed -n 1,9p a", true),
            ("make || tail -5 log", true),
            ("make | tail -5", false),
            ("make 2>&1 |head", false),
            ("make | cat - a", true),
            ("x=$(head -3 a); echo $x", true),
            ("한글 && /usr/bin/nl a", true),
            ("./cat-stats --head=3x", false),
            ("./tail.sh; python3 cat.py", false),
            ("git show HEAD", true),
            ("/usr/bin/git -C d show HEAD:a", true),
            ("git cat-file -p 1a2b3c", true),
            ("npm show react", false),
            ("less a", true),
            ("make | less", false),
            ("make | more", false),
            ("make |bat -p", false),
            ("curl http://localhost:80", false),
        ] {
            assert_eq!(reads_file(command), expected, "{command}");
        }
    }

    #[test]
    fn summary_table() {
        for (words, expected) in [
            (&["git", "diff", "A", "B"][..], Some(Kind::Diff)),
            (&["git", "-C", "d", "show", "HEAD"], Some(Kind::GitShow)),
            (&["git", "show", "HEAD:a"], None),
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
