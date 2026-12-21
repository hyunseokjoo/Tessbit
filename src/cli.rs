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
}
