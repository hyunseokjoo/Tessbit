const PROGRAMS: &str = "cat sed head tail awk cut wc nl sort uniq tr jq rg grep ag fd ls find tree du
    stat cargo rustc npm npx pnpm yarn bun node jest vitest tsc eslint pytest make go gradle git gh docker
    kubectl curl wget python ruby bash sh zsh echo printf env cd pwd xargs pip uv brew orca codex claude
    tessbit rtk swift xcodebuild git-lfs ps lsof kill sleep rm cp mv mkdir chmod touch open defaults osascript ffmpeg";

fn subcommands(program: &str) -> &'static [&'static str] {
    match program {
        "git" => &[
            "diff", "status", "log", "show", "grep", "branch", "add", "commit", "push", "checkout",
            "fetch", "worktree",
        ],
        "cargo" => &["test", "build", "clippy", "check", "run", "fmt"],
        "gh" => &["api", "issue", "pr", "run"],
        "npm" => &["test", "run", "install"],
        _ => &[],
    }
}

fn words(command: &str) -> Option<Vec<Option<String>>> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut separated = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        if "|;&\n".contains(c) {
            out.extend(word.take().map(Some));
            separated = true;
            continue;
        }
        if std::mem::take(&mut separated) {
            out.push(None);
        }
        match c {
            ' ' | '\t' | '\r' => out.extend(word.take().map(Some)),
            '#' => {
                out.extend(word.take().map(Some));
                chars.by_ref().find(|&c| c == '\n');
            }
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\') => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.push(word);
    Some(out)
}

pub(super) fn classify(command: &str) -> String {
    let Some(tokens) = words(command) else {
        return "other".to_owned();
    };
    let mut chunks = Vec::new();
    let mut args = Vec::new();
    for token in tokens.into_iter().chain([None]) {
        match token {
            Some(token) => args.push(token),
            None if !args.is_empty() => chunks.push(std::mem::take(&mut args)),
            None => {}
        }
    }
    let assignment = |word: &str| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
    };
    for args in &chunks {
        let mut args = args.as_slice();
        while let Some((first, rest)) = args.split_first()
            && (assignment(first) || first == "env" || first == "command")
        {
            args = rest;
        }
        let Some(first) = args.first() else {
            continue;
        };
        let mut program = first.rsplit('/').next().unwrap_or(first).to_owned();
        if chunks.len() > 1 && matches!(program.as_str(), "cd" | "export" | "set") {
            continue;
        }
        if matches!(program.as_str(), "python3" | "python3.12") {
            program = "python".to_owned();
        }
        if matches!(program.as_str(), "npx" | "pnpm" | "yarn" | "bun" | "uv")
            && let Some(tool) = args.get(1)
            && matches!(
                tool.as_str(),
                "tsc" | "eslint" | "vitest" | "jest" | "pytest"
            )
        {
            program = tool.clone();
        }
        if !PROGRAMS.split_whitespace().any(|p| p == program) {
            return "other".to_owned();
        }
        if program == "rg" && args.iter().any(|a| a == "--files") {
            return "rg --files".to_owned();
        }
        if let Some(sub) = args[1..]
            .iter()
            .find(|a| subcommands(&program).contains(&a.as_str()))
        {
            program = format!("{program} {sub}");
        }
        return program;
    }
    "other".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_matches_usage_py() {
        for (command, label) in [
            ("# note\ngit status", "git status"),
            ("echo a#b; ls", "echo"),
            ("cd x && git diff --stat", "git diff"),
            ("FOO=1 env cargo test -q", "cargo test"),
            ("npx tsc -p .", "tsc"),
            ("python3 x.py", "python"),
            ("rg --files src", "rg --files"),
            ("\"unterminated", "other"),
            ("git -C /p log", "git log"),
            ("a | b", "other"),
            ("orca orchestration check", "orca"),
            ("ls \"a|b\"", "ls"),
            ("cd x && export Y=1 && gh pr view 3", "gh pr"),
            ("/usr/bin/git push", "git push"),
            ("echo \"a\\\"b\" && ls", "echo"),
            ("time cargo build", "other"),
            ("", "other"),
        ] {
            assert_eq!(classify(command), label, "{command:?}");
        }
    }
}
