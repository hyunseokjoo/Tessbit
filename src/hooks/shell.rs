const RESERVED: &[&str] = &[
    "!", "[[", "]]", "{", "}", "case", "coproc", "do", "done", "elif", "else", "esac", "fi", "for",
    "foreach", "function", "if", "repeat", "select", "then", "until", "while",
];

pub(super) struct Stage<'a> {
    pub(super) words: Vec<&'a str>,
    pub(super) redirected: bool,
    pub(super) start: usize,
    pub(super) end: usize,
}

pub(super) struct Script<'a> {
    pub(super) lists: Vec<Vec<Vec<Stage<'a>>>>,
    pub(super) starts: Vec<usize>,
    pub(super) plain: bool,
}

enum Token<'a> {
    Word(&'a str, usize),
    Redirect(usize),
    End(bool),
    AndOr,
    Pipe,
}

pub(super) fn parse(command: &str) -> Option<Script<'_>> {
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

pub(super) fn program<'a, 'b>(words: &'b [&'a str]) -> Option<(&'a str, &'b [&'a str])> {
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
