use crate::{hooks::install::Agent, summarize};
use std::{ffi::OsString, net::SocketAddr};
use tessbit::Mode;

#[derive(Debug, PartialEq)]
pub enum Command {
    Version,
    Init,
    InitAgent(Agent, bool),
    DetachAgent(Agent),
    Status,
    ImportUsage,
    Stats {
        daily: bool,
        json: bool,
        all: bool,
    },
    Audit {
        days: u64,
        json: bool,
        compare: Option<String>,
    },
    Gateway(SocketAddr),
    Filter {
        mode: Mode,
        store: bool,
        pipeline: bool,
        session: Option<String>,
        label: Option<String>,
        cap: bool,
    },
    Summarize(summarize::Kind, OsString),
    SummarizeStore {
        kind: summarize::Kind,
        pipeline: bool,
    },
    MemoryAdd,
    Recall(String),
    Run {
        program: OsString,
        args: Vec<OsString>,
        store: bool,
    },
    Forget(String),
    HookClaude(bool),
    HookCodex(bool),
    Relay,
    Bit {
        name: String,
        enabled: bool,
    },
    MemorySearch(String),
    MemorySwitch(String),
    MemoryPin(i64),
    MemoryUnpin,
    MemoryPreview,
}

fn store_flag(flags: &[OsString]) -> Result<bool, ()> {
    match flags {
        [] => Ok(false),
        [flag] if flag == "--store" => Ok(true),
        _ => Err(()),
    }
}

pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Command, ()> {
    let args = args.collect::<Vec<_>>();
    match args.as_slice() {
        [cmd, kind, keep, file] if cmd == "summarize" && keep == "--keep" => {
            let kind = summarize::Kind::parse(kind.to_str().ok_or(())?).ok_or(())?;
            Ok(Command::Summarize(kind, file.clone()))
        }
        [cmd, kind, store, rest @ ..]
            if cmd == "summarize" && store == "--store" && kind != "--store" =>
        {
            parse([cmd, store, kind].into_iter().chain(rest).cloned())
        }
        [cmd, store, kind, rest @ ..] if cmd == "summarize" && store == "--store" => {
            let kind = summarize::Kind::parse(kind.to_str().ok_or(())?).ok_or(())?;
            let pipeline = match rest {
                [] => false,
                [flag] if flag == "--pipeline" => true,
                _ => return Err(()),
            };
            Ok(Command::SummarizeStore { kind, pipeline })
        }
        [arg, action, name] if arg == "bit" => {
            let enabled = match action.to_str() {
                Some("enable") => true,
                Some("disable") => false,
                _ => return Err(()),
            };
            Ok(Command::Bit {
                name: name.to_str().ok_or(())?.to_owned(),
                enabled,
            })
        }
        [arg] if arg == "gateway" => Ok(Command::Gateway(SocketAddr::from(([127, 0, 0, 1], 0)))),
        [arg, flag, value] if arg == "gateway" && flag == "--listen" => {
            let address = value.to_str().ok_or(())?.parse().map_err(|_| ())?;
            Ok(Command::Gateway(address))
        }
        [arg, flags @ ..] if arg == "stats" => {
            let (mut daily, mut json, mut all) = (false, false, false);
            for flag in flags {
                match flag.to_str() {
                    Some("--daily") if !daily => daily = true,
                    Some("--json") if !json => json = true,
                    Some("--all") if !all => all = true,
                    _ => return Err(()),
                }
            }
            Ok(Command::Stats { daily, json, all })
        }
        [arg, flags @ ..] if arg == "audit" => {
            let (mut days, mut json, mut compare) = (None, false, None);
            let mut flags = flags.iter();
            while let Some(flag) = flags.next() {
                match flag.to_str() {
                    Some("--json") if !json => json = true,
                    Some("--compare") if compare.is_none() => {
                        compare = Some(flags.next().and_then(|v| v.to_str()).ok_or(())?.to_owned())
                    }
                    Some("--days") if days.is_none() => {
                        days = Some(
                            flags
                                .next()
                                .and_then(|v| v.to_str()?.parse().ok())
                                .filter(|&n| n > 0)
                                .ok_or(())?,
                        )
                    }
                    _ => return Err(()),
                }
            }
            Ok(Command::Audit {
                days: days.unwrap_or(14),
                json,
                compare,
            })
        }
        [arg, sub] if arg == "usage" && sub == "import" => Ok(Command::ImportUsage),
        [arg, sub] if arg == "memory" && sub == "add" => Ok(Command::MemoryAdd),
        [arg, agent, flags @ ..] if arg == "hook" => {
            let store = store_flag(flags)?;
            match agent.to_str() {
                Some("claude") => Ok(Command::HookClaude(store)),
                Some("codex") => Ok(Command::HookCodex(store)),
                _ => Err(()),
            }
        }
        [arg, flags @ ..] if arg == "run" => {
            let at = flags.iter().position(|f| f == "--").ok_or(())?;
            let (program, args) = flags[at + 1..].split_first().ok_or(())?;
            Ok(Command::Run {
                program: program.clone(),
                args: args.to_vec(),
                store: store_flag(&flags[..at])?,
            })
        }
        [arg, id] if arg == "recall" => Ok(Command::Recall(id.to_str().ok_or(())?.to_owned())),
        [arg, id] if arg == "forget" => Ok(Command::Forget(id.to_str().ok_or(())?.to_owned())),
        [arg, sub, id] if arg == "memory" && sub == "pin" => Ok(Command::MemoryPin(
            id.to_str().ok_or(())?.parse().map_err(|_| ())?,
        )),
        [arg, sub] if arg == "memory" && sub == "unpin" => Ok(Command::MemoryUnpin),
        [arg, sub] if arg == "memory" && sub == "preview" => Ok(Command::MemoryPreview),
        [arg, sub, name] if arg == "memory" && sub == "switch" => {
            Ok(Command::MemorySwitch(name.to_str().ok_or(())?.to_owned()))
        }
        [arg, sub, query] if arg == "memory" && sub == "search" => {
            Ok(Command::MemorySearch(query.to_str().ok_or(())?.to_owned()))
        }
        [arg] if arg == "init" => Ok(Command::Init),
        [arg, flag, agent, flags @ ..] if arg == "init" && flag == "--agent" => {
            Ok(Command::InitAgent(
                Agent::parse(agent.to_str().ok_or(())?).ok_or(())?,
                store_flag(flags)?,
            ))
        }
        [arg, flag, agent] if arg == "detach" && flag == "--agent" => Ok(Command::DetachAgent(
            Agent::parse(agent.to_str().ok_or(())?).ok_or(())?,
        )),
        [arg] if arg == "status" => Ok(Command::Status),
        [arg] if arg == "--version" => Ok(Command::Version),
        [arg, flag, pipeline]
            if arg == "filter" && flag == "--stderr" && pipeline == "--pipeline" =>
        {
            Ok(Command::Relay)
        }
        [arg, flags @ ..] if arg == "filter" => {
            let (mut mode, mut store, mut pipeline, mut cap) = (None, false, false, false);
            let (mut session, mut label) = (None, None);
            let mut flags = flags.iter();
            while let Some(flag) = flags.next() {
                let mut value = || flags.next().and_then(|v| v.to_str()).ok_or(());
                match flag.to_str() {
                    Some("--store") if !store => store = true,
                    Some("--pipeline") if !pipeline => pipeline = true,
                    Some("--cap") if !cap => cap = true,
                    Some("--mode") if mode.is_none() => {
                        mode = Some(Mode::parse(value()?).ok_or(())?)
                    }
                    Some("--session") if session.is_none() => session = Some(value()?.to_owned()),
                    Some("--label") if label.is_none() => label = Some(value()?.to_owned()),
                    _ => return Err(()),
                }
            }
            if store && (session.is_some() || cap) || label.is_some() && session.is_none() {
                return Err(());
            }
            Ok(Command::Filter {
                mode: mode.unwrap_or(Mode::Pass),
                store,
                pipeline,
                session,
                label,
                cap,
            })
        }
        _ => Err(()),
    }
}

pub fn version(value: &str) -> String {
    format!("tessbit {value}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_request_is_parsed() {
        assert_eq!(
            parse(["--version".into()].into_iter()),
            Ok(Command::Version)
        );
    }

    #[test]
    fn version_formats_release() {
        assert_eq!(version("1.2.3"), "tessbit 1.2.3");
    }

    #[test]
    fn version_preserves_prerelease() {
        assert_eq!(version("1.2.3-rc.1"), "tessbit 1.2.3-rc.1");
    }

    #[test]
    fn audit_flags_are_parsed() {
        let parse = |args: &[&str]| parse(args.iter().map(Into::into));
        assert_eq!(
            parse(&["audit"]),
            Ok(Command::Audit {
                days: 14,
                json: false,
                compare: None
            })
        );
        assert_eq!(
            parse(&["audit", "--json", "--days", "3"]),
            Ok(Command::Audit {
                days: 3,
                json: true,
                compare: None
            })
        );
        assert_eq!(
            parse(&["audit", "--compare", "4a836d2", "--json"]),
            Ok(Command::Audit {
                days: 14,
                json: true,
                compare: Some("4a836d2".into())
            })
        );
        assert!(parse(&["audit", "--compare"]).is_err());
        assert!(parse(&["audit", "--compare", "a", "--compare", "b"]).is_err());
        assert!(parse(&["audit", "--days", "0"]).is_err());
        assert!(parse(&["audit", "--days"]).is_err());
    }

    #[test]
    fn reject_unknown_mode() {
        assert!(parse(["filter", "--mode", "raw"].into_iter().map(Into::into)).is_err());
    }

    fn parse_line(line: &str) -> Result<Command, ()> {
        parse(line.split_whitespace().map(Into::into))
    }

    #[test]
    fn every_usage_form_parses() {
        let stats = |daily, json, all| Command::Stats { daily, json, all };
        let audit = |days, json, compare: Option<&str>| Command::Audit {
            days,
            json,
            compare: compare.map(Into::into),
        };
        let filter = |mode, store, pipeline, cap| Command::Filter {
            mode,
            store,
            pipeline,
            session: None,
            label: None,
            cap,
        };
        let session = |label: Option<&str>, pipeline, cap| Command::Filter {
            mode: Mode::Logs,
            store: false,
            pipeline,
            session: Some("claude:1".into()),
            label: label.map(Into::into),
            cap,
        };
        let run = |args: &[&str], store| Command::Run {
            program: "cargo".into(),
            args: args.iter().map(Into::into).collect(),
            store,
        };
        let bit = |enabled| Command::Bit {
            name: "compression.logs".into(),
            enabled,
        };
        let summarize_store = |kind, pipeline| Command::SummarizeStore { kind, pipeline };
        use summarize::Kind;
        for (line, expected) in [
            ("--version", Command::Version),
            ("init", Command::Init),
            (
                "init --agent claude",
                Command::InitAgent(Agent::Claude, false),
            ),
            (
                "init --agent codex --store",
                Command::InitAgent(Agent::Codex, true),
            ),
            ("detach --agent claude", Command::DetachAgent(Agent::Claude)),
            ("detach --agent codex", Command::DetachAgent(Agent::Codex)),
            ("status", Command::Status),
            ("memory add", Command::MemoryAdd),
            ("memory search query", Command::MemorySearch("query".into())),
            ("memory switch name", Command::MemorySwitch("name".into())),
            ("memory pin 7", Command::MemoryPin(7)),
            ("memory pin -7", Command::MemoryPin(-7)),
            ("memory unpin", Command::MemoryUnpin),
            ("memory preview", Command::MemoryPreview),
            ("usage import", Command::ImportUsage),
            ("stats", stats(false, false, false)),
            ("stats --daily", stats(true, false, false)),
            ("stats --json", stats(false, true, false)),
            ("stats --all", stats(false, false, true)),
            ("stats --all --json --daily", stats(true, true, true)),
            ("audit", audit(14, false, None)),
            ("audit --days 3", audit(3, false, None)),
            ("audit --compare v1.2.3", audit(14, false, Some("v1.2.3"))),
            ("audit --compare --json", audit(14, false, Some("--json"))),
            (
                "audit --compare 2026-12-20T00:00:00Z --json --days 3",
                audit(3, true, Some("2026-12-20T00:00:00Z")),
            ),
            ("bit enable compression.logs", bit(true)),
            ("bit disable compression.logs", bit(false)),
            ("filter", filter(Mode::Pass, false, false, false)),
            (
                "filter --mode logs",
                filter(Mode::Logs, false, false, false),
            ),
            (
                "filter --pipeline --store --mode json",
                filter(Mode::Json, true, true, false),
            ),
            (
                "filter --cap --pipeline",
                filter(Mode::Pass, false, true, true),
            ),
            (
                "filter --mode logs --session claude:1",
                session(None, false, false),
            ),
            (
                "filter --cap --label text --session claude:1 --pipeline --mode logs",
                session(Some("text"), true, true),
            ),
            ("filter --stderr --pipeline", Command::Relay),
            ("recall ref", Command::Recall("ref".into())),
            ("forget ref", Command::Forget("ref".into())),
            ("run -- cargo", run(&[], false)),
            ("run --store -- cargo test", run(&["test"], true)),
            (
                "run -- cargo test -- --store",
                run(&["test", "--", "--store"], false),
            ),
            ("hook claude", Command::HookClaude(false)),
            ("hook claude --store", Command::HookClaude(true)),
            ("hook codex", Command::HookCodex(false)),
            ("hook codex --store", Command::HookCodex(true)),
            (
                "summarize pytest --keep new.log",
                Command::Summarize(Kind::Pytest, "new.log".into()),
            ),
            (
                "summarize --store pytest",
                summarize_store(Kind::Pytest, false),
            ),
            (
                "summarize --store pytest --pipeline",
                summarize_store(Kind::Pytest, true),
            ),
            (
                "summarize pytest --store",
                summarize_store(Kind::Pytest, false),
            ),
            (
                "summarize pytest --store --pipeline",
                summarize_store(Kind::Pytest, true),
            ),
            ("gateway", Command::Gateway("127.0.0.1:0".parse().unwrap())),
            (
                "gateway --listen 127.0.0.1:8080",
                Command::Gateway("127.0.0.1:8080".parse().unwrap()),
            ),
        ] {
            assert_eq!(parse_line(line), Ok(expected), "{line}");
        }
    }

    #[test]
    fn malformed_requests_are_rejected() {
        for line in [
            "",
            "unknown",
            "--version extra",
            "init extra",
            "init --agent",
            "init --agent unknown",
            "init --agent claude --store --store",
            "init --store --agent claude",
            "detach",
            "detach --agent unknown",
            "detach --agent claude --store",
            "status extra",
            "memory",
            "memory unknown",
            "memory add extra",
            "memory search",
            "memory search two words",
            "memory switch",
            "memory pin",
            "memory pin seven",
            "memory unpin 7",
            "memory preview extra",
            "usage",
            "usage import extra",
            "stats --unknown",
            "stats --daily --daily",
            "stats --json --json",
            "stats --all --all",
            "audit extra",
            "audit --json --json",
            "audit --days 3 --days 4",
            "audit --days -1",
            "audit --compare a --json --compare b",
            "bit",
            "bit enable",
            "bit toggle compression.logs",
            "bit enable compression.logs extra",
            "filter extra",
            "filter --mode",
            "filter --mode logs --mode logs",
            "filter --store --store",
            "filter --pipeline --pipeline",
            "filter --cap --cap",
            "filter --session",
            "filter --session a --session b",
            "filter --session a --label b --label c",
            "filter --session a --label",
            "filter --label text",
            "filter --store --session claude:1",
            "filter --store --cap",
            "filter --stderr",
            "filter --pipeline --stderr",
            "filter --stderr --pipeline --cap",
            "recall",
            "recall ref extra",
            "forget",
            "forget ref extra",
            "run",
            "run cargo",
            "run --",
            "run --store --store -- cargo",
            "run --unknown -- cargo",
            "hook",
            "hook unknown",
            "hook claude --store --store",
            "hook claude --unknown",
            "summarize",
            "summarize pytest",
            "summarize --keep new.log",
            "summarize pytest --keep",
            "summarize unknown --keep new.log",
            "summarize --store --keep new.log",
            "summarize --store",
            "summarize --store unknown",
            "summarize --store --store pytest",
            "summarize pytest --store --store",
            "summarize pytest --pipeline --store",
            "summarize --store pytest --pipeline --pipeline",
            "gateway --listen",
            "gateway --listen localhost",
            "gateway --listen 127.0.0.1:8080 extra",
        ] {
            assert_eq!(parse_line(line), Err(()), "{line}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_paths_and_child_arguments_may_be_non_utf8() {
        use std::os::unix::ffi::OsStringExt;
        let raw = || OsString::from_vec(vec![0xff]);
        let parse_raw = |line: &str| {
            parse(
                line.split_whitespace()
                    .map(|word| if word == "RAW" { raw() } else { word.into() }),
            )
        };
        assert_eq!(
            parse_raw("summarize pytest --keep RAW"),
            Ok(Command::Summarize(summarize::Kind::Pytest, raw()))
        );
        assert_eq!(
            parse_raw("run -- RAW RAW"),
            Ok(Command::Run {
                program: raw(),
                args: vec![raw()],
                store: false,
            })
        );
        for line in [
            "RAW",
            "init --agent RAW",
            "memory RAW",
            "memory search RAW",
            "stats RAW",
            "audit --compare RAW",
            "bit enable RAW",
            "filter --session RAW",
            "recall RAW",
            "hook RAW",
            "summarize RAW --keep new.log",
            "summarize --store RAW",
            "gateway --listen RAW",
        ] {
            assert_eq!(parse_raw(line), Err(()), "{line}");
        }
    }
}
