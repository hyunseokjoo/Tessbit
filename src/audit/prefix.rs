use super::{
    percent,
    transcript::{blocks, text},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::{self, Write},
};
use tessbit::{check_token_spans, count_tokens};

#[derive(Clone, Copy, PartialEq)]
enum Part {
    System,
    BuiltinTools,
    McpTools,
    MultiAgentTools,
    DeferredTools,
    McpInstructions,
    Skills,
    Agents,
    Hooks,
    InstructionFiles,
    Memory,
    Environment,
    FirstUserMessage,
    Other,
}

const PARTS: [&str; 15] = [
    "system",
    "builtin_tools",
    "mcp_tools",
    "multi_agent_tools",
    "deferred_tools",
    "mcp_instructions",
    "skills",
    "agents",
    "session_start_hooks",
    "instruction_files",
    "memory",
    "environment",
    "first_user_message",
    "other",
    "unattributed",
];
const UNATTRIBUTED: usize = 14;

const CODEX_DEVELOPER: [(&str, Part); 6] = [
    ("You are Codex", Part::System),
    ("<skills_instructions>", Part::Skills),
    ("<permissions", Part::Environment),
    ("<tools>", Part::DeferredTools),
    ("<multi_agent", Part::Agents),
    ("<collaboration", Part::Agents),
];
const CODEX_USER: [(&str, Part); 3] = [
    ("# AGENTS.md", Part::InstructionFiles),
    ("<environment_context>", Part::Environment),
    ("<", Part::Other),
];

const MCP: usize = 0;
const SKILLS: usize = 1;
const AGENTS: usize = 2;
const BUILTIN: usize = 3;

const HEADERS: [(&str, Part); 13] = [
    ("SessionStart", Part::Hooks),
    ("SubagentStart", Part::Hooks),
    ("# Environment", Part::Environment),
    ("# VSCode Extension Context", Part::Environment),
    ("# Memory", Part::Memory),
    ("# auto memory", Part::Memory),
    (
        "The following tools just became available",
        Part::DeferredTools,
    ),
    ("The following deferred tools", Part::DeferredTools),
    ("# MCP Server Instructions", Part::McpInstructions),
    ("The following MCP servers", Part::McpInstructions),
    ("Available agent types", Part::Agents),
    ("The following skills are available", Part::Skills),
    ("While bypass permissions mode", Part::Other),
];

fn tokens(text: &str) -> u64 {
    check_token_spans(text, "")
        .and_then(|()| count_tokens(text))
        .unwrap_or(0)
}

fn ident(name: &str) -> Option<&str> {
    (!name.is_empty()
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c)))
    .then_some(name)
}

fn entries(section: &str) -> impl Iterator<Item = &str> {
    section
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| ident(line.split_once(": ").map_or(line, |(name, _)| name)))
}

fn namespace(name: &str) -> &str {
    name.split_once(':').map_or("(none)", |(ns, _)| ns)
}

fn claude_server(name: &str) -> Option<&str> {
    name.strip_prefix("mcp__")?.split("__").next()
}

#[derive(Default)]
pub struct Head {
    parts: [u64; UNATTRIBUTED],
    listed: BTreeMap<(usize, String), u64>,
    shapes: HashMap<String, Value>,
    blobs: HashMap<String, Value>,
    done: bool,
    base: Option<String>,
    namespaces: HashMap<String, String>,
    skills: HashMap<String, String>,
    commands: Vec<String>,
}

impl Head {
    fn add(&mut self, part: Part, text: &str) {
        self.parts[part as usize] += tokens(text);
    }

    fn list(&mut self, list: usize, name: &str, n: u64) {
        *self.listed.entry((list, name.to_owned())).or_default() += n;
    }

    fn section(&mut self, part: Part, text: &str) {
        self.add(part, text);
        match part {
            Part::Skills => {
                for name in entries(text) {
                    self.list(SKILLS, namespace(name), 1);
                    self.skills.insert(name.to_owned(), name.to_owned());
                }
            }
            Part::Agents => entries(text).for_each(|name| self.list(AGENTS, namespace(name), 1)),
            Part::DeferredTools => text
                .lines()
                .filter_map(ident)
                .filter_map(claude_server)
                .for_each(|server| self.list(MCP, server, 1)),
            _ => {}
        }
    }

    fn sections(&mut self, text: &str, mut part: Part, headings: bool) {
        let (mut start, mut at) = (0, 0);
        for line in text.split_inclusive('\n') {
            let next = HEADERS
                .iter()
                .find(|(header, _)| line.starts_with(header))
                .map(|&(_, part)| part)
                .or_else(|| (headings && line.starts_with("# ")).then_some(Part::System));
            if let Some(next) = next {
                self.section(part, &text[start..at]);
                (part, start) = (next, at);
            }
            at += line.len();
        }
        self.section(part, &text[start..]);
    }

    fn tool(&mut self, tool: &Value, listed: bool) {
        let name = tool["name"].as_str().unwrap_or("");
        let n = tokens(&tool.to_string());
        if let Some(server) = claude_server(name) {
            self.parts[Part::McpTools as usize] += n;
            if listed {
                self.list(MCP, server, 1);
            }
            return;
        }
        self.parts[Part::BuiltinTools as usize] += n;
        if listed && let Some(name) = ident(name) {
            self.list(BUILTIN, name, n);
        }
    }

    fn claude_text(&mut self, text: &str, system: bool) {
        if system || text.starts_with("SessionStart") {
            return self.sections(text, Part::Other, false);
        }
        let Some(rest) = text.strip_prefix("<system-reminder>\n") else {
            return self.add(Part::FirstUserMessage, text);
        };
        if rest.starts_with("As you answer") {
            return self.add(Part::Environment, text);
        }
        let mut cuts = text
            .match_indices("\nContents of ")
            .map(|(i, _)| i + 1)
            .collect::<Vec<_>>();
        if cuts.is_empty() {
            return self.add(Part::Other, text);
        }
        cuts[0] = 0;
        cuts.push(text.len());
        for pair in cuts.windows(2) {
            let chunk = &text[pair[0]..pair[1]];
            let name = chunk.rsplit("\nContents of ").next().unwrap_or(chunk);
            let part = if name.lines().next().unwrap_or("").contains("MEMORY.md") {
                Part::Memory
            } else {
                Part::InstructionFiles
            };
            self.add(part, chunk);
        }
    }

    pub fn claude(&mut self, row: &Value) {
        if self.done {
            return;
        }
        let store = |map: &mut HashMap<String, Value>, key: &str, value: &str| {
            if let Some(hash) = row[key].as_str() {
                map.insert(hash.to_owned(), row[value].clone());
            }
        };
        match row["type"].as_str() {
            Some("api-request-shape") => store(&mut self.shapes, "shapeHash", "shape"),
            Some("api-request-blob") => store(&mut self.blobs, "hash", "message"),
            Some("api-request") => {
                self.done = true;
                let shapes = std::mem::take(&mut self.shapes);
                let blobs = std::mem::take(&mut self.blobs);
                let Some(shape) = row["shapeHash"].as_str().and_then(|h| shapes.get(h)) else {
                    return;
                };
                for block in blocks(&shape["system"]) {
                    self.sections(block["text"].as_str().unwrap_or(""), Part::System, true);
                }
                for tool in blocks(&shape["tools"]) {
                    self.tool(tool, true);
                }
                for hash in blocks(&row["tail"]).iter().filter_map(Value::as_str) {
                    let Some(message) = blobs.get(hash) else {
                        continue;
                    };
                    let system = message["role"] == "system";
                    if let Some(text) = message["content"].as_str() {
                        self.claude_text(text, system);
                    }
                    for block in blocks(&message["content"]) {
                        match block["type"].as_str() {
                            Some("text") => {
                                self.claude_text(block["text"].as_str().unwrap_or(""), system)
                            }
                            Some("tool_addition") => self.tool(&block["tool"]["definition"], false),
                            Some("tool_result") => {
                                self.add(Part::FirstUserMessage, &text(&block["content"]))
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn codex_text(&mut self, text: &str, developer: bool) {
        if self.base.as_deref() == Some(text) {
            return;
        }
        let (table, fallback) = if developer {
            (&CODEX_DEVELOPER[..], Part::Other)
        } else {
            (&CODEX_USER[..], Part::FirstUserMessage)
        };
        let part = table
            .iter()
            .find(|(prefix, _)| text.starts_with(prefix))
            .map_or(fallback, |&(_, part)| part);
        self.add(part, text);
        if part == Part::Skills {
            for line in text.lines().filter_map(|line| line.strip_prefix("- ")) {
                let Some(name) = ident(line.split_once(": ").map_or(line, |(name, _)| name)) else {
                    continue;
                };
                self.list(SKILLS, namespace(name), 1);
                if let Some(dir) = line
                    .rsplit_once("/SKILL.md)")
                    .and_then(|(path, _)| path.rsplit('/').next())
                {
                    self.skills
                        .entry(dir.to_owned())
                        .or_insert_with(|| name.to_owned());
                }
            }
        } else if part == Part::DeferredTools {
            entries(text)
                .filter_map(|name| name.strip_prefix("mcp__"))
                .for_each(|server| self.list(MCP, server, 1));
        }
    }

    pub fn codex(&mut self, row: &Value) {
        if self.done {
            return;
        }
        let payload = &row["payload"];
        match (row["type"].as_str(), payload["type"].as_str()) {
            (Some("session_meta"), _) => {
                if let Some(text) = payload["base_instructions"]["text"].as_str() {
                    self.add(Part::System, text);
                    self.base = Some(text.to_owned());
                }
            }
            (Some("token_usage_record"), _) => self.done = true,
            (Some("response_item"), Some("additional_tools")) => {
                for group in blocks(&payload["tools"]) {
                    let name = group["name"].as_str().unwrap_or("");
                    for tool in blocks(&group["tools"])
                        .iter()
                        .filter_map(|t| t["name"].as_str())
                    {
                        self.namespaces.insert(tool.to_owned(), name.to_owned());
                    }
                    let n = tokens(&group.to_string());
                    if let Some(server) = name.strip_prefix("mcp__") {
                        self.list(MCP, server, blocks(&group["tools"]).len() as u64);
                    }
                    let part = match name {
                        _ if name.starts_with("mcp__") => Part::McpTools,
                        "collaboration" => Part::MultiAgentTools,
                        _ => Part::BuiltinTools,
                    };
                    self.parts[part as usize] += n;
                    if part != Part::McpTools
                        && let Some(name) = ident(name)
                    {
                        self.list(BUILTIN, name, n);
                    }
                }
            }
            (Some("response_item"), Some("message")) => {
                let developer = payload["role"] == "developer";
                if developer || payload["role"] == "user" {
                    for block in blocks(&payload["content"]) {
                        self.codex_text(block["text"].as_str().unwrap_or(""), developer);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn group<'a>(&'a self, tool: &'a str) -> &'a str {
        match self.namespaces.get(tool) {
            Some(group) => group,
            None if tool.starts_with("mcp__") => tool,
            None => "functions",
        }
    }

    fn server<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        let rest = name.strip_prefix("mcp__")?;
        let listed = self
            .listed
            .keys()
            .filter(|(list, server)| {
                *list == MCP
                    && rest
                        .strip_prefix(server.as_str())
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with('_'))
            })
            .map(|(_, server)| server.as_str())
            .max_by_key(|server| server.len());
        listed.or_else(|| rest.split("__").next())
    }
}

#[derive(Default)]
pub struct Composition {
    tokens: [u64; PARTS.len()],
    cost: [f64; PARTS.len()],
    sessions: usize,
    unattributed: usize,
    scales: Vec<f64>,
    listed: BTreeMap<(usize, String), Vec<u64>>,
    used: BTreeMap<(usize, String), u64>,
    ids: HashSet<String>,
}

impl Composition {
    pub fn add(&mut self, head: Head, first: u64, prefix: u64, cost: f64) {
        self.sessions += 1;
        for name in &head.commands {
            if head.skills.contains_key(name) {
                self.used(SKILLS, namespace(name));
            }
        }
        for (key, n) in head.listed {
            self.listed.entry(key).or_default().push(n);
        }
        let total = head.parts.iter().sum::<u64>();
        if total == 0 {
            self.unattributed += 1;
            self.tokens[UNATTRIBUTED] += prefix;
            self.cost[UNATTRIBUTED] += cost;
            return;
        }
        self.scales.push(first as f64 / total as f64);
        let mut left = prefix;
        for (i, &part) in head.parts.iter().enumerate() {
            let share = (u128::from(prefix) * u128::from(part) / u128::from(total)) as u64;
            self.tokens[i] += share;
            self.cost[i] += cost * part as f64 / total as f64;
            left -= share;
        }
        let largest = (0..UNATTRIBUTED).rev().max_by_key(|&i| head.parts[i]);
        self.tokens[largest.unwrap_or(0)] += left;
    }

    fn used(&mut self, list: usize, name: &str) {
        *self.used.entry((list, name.to_owned())).or_default() += 1;
    }

    fn fresh(&mut self, id: Option<&str>) -> bool {
        id.is_some_and(|id| self.ids.insert(id.to_owned()))
    }

    pub fn claude_call(&mut self, block: &Value) {
        let Some(name) = block["name"].as_str().and_then(ident) else {
            return;
        };
        if !self.fresh(block["id"].as_str()) {
            return;
        }
        if let Some(server) = claude_server(name) {
            return self.used(MCP, server);
        }
        self.used(BUILTIN, name);
        let input = &block["input"];
        let (list, called) = match name {
            "Skill" => (SKILLS, input["skill"].as_str()),
            "Agent" | "Task" => (
                AGENTS,
                Some(input["subagent_type"].as_str().unwrap_or("general-purpose")),
            ),
            _ => return,
        };
        if let Some(called) = called.and_then(|c| ident(c.trim_start_matches('/'))) {
            self.used(list, namespace(called));
        }
    }

    pub fn codex_call(&mut self, head: &Head, id: Option<&str>, group: &str, input: &str) {
        if !self.fresh(id) {
            return;
        }
        if let Some(group) = ident(group) {
            match head.server(group) {
                Some(server) => self.used(MCP, server),
                None => self.used(BUILTIN, group),
            }
        }
        for (at, _) in input.match_indices("tools.mcp__") {
            let call = &input[at + "tools.".len()..];
            let end = call
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(call.len());
            if call[end..].trim_start().starts_with('(')
                && let Some(server) = head.server(&call[..end]).and_then(ident)
            {
                self.used(MCP, server);
            }
        }
        let read = input
            .match_indices("/SKILL.md")
            .filter_map(|(at, _)| input[..at].rsplit('/').next())
            .flat_map(|dir| {
                dir.strip_suffix('}')
                    .and_then(|dirs| dirs.rsplit_once('{'))
                    .map_or(dir, |(_, dirs)| dirs)
                    .split(',')
            })
            .filter_map(|dir| head.skills.get(dir))
            .collect::<BTreeSet<_>>();
        for name in read {
            self.used(SKILLS, namespace(name));
        }
    }

    pub fn claude_command(&mut self, head: &mut Head, id: Option<&str>, text: &str) {
        if !text.starts_with("<command-") || !self.fresh(id) {
            return;
        }
        if let Some(name) = text
            .split_once("<command-name>/")
            .and_then(|(_, rest)| rest.split_once("</command-name>"))
            .and_then(|(name, _)| ident(name))
        {
            head.commands.push(name.to_owned());
        }
    }

    pub fn codex_skill(&mut self, text: &str) {
        if let Some(name) = text
            .strip_prefix("<skill>\n<name>")
            .and_then(|rest| rest.split_once("</name>"))
            .and_then(|(name, _)| ident(name))
        {
            self.used(SKILLS, namespace(name));
        }
    }

    pub fn report(mut self, input: u64, prefix: u64, cost: f64) -> PrefixComposition {
        self.scales.sort_by(f64::total_cmp);
        let components = PARTS
            .iter()
            .zip(self.tokens)
            .zip(self.cost)
            .map(|((&name, tokens), part_cost)| Component {
                name,
                tokens,
                prefix_percent: percent(tokens as f64, prefix as f64),
                input_percent: percent(tokens as f64, input as f64),
                cost_percent: percent(part_cost, cost),
            })
            .collect();
        let mut lists: [Vec<Listed>; 4] = Default::default();
        let mut sums: [Vec<u64>; 4] = Default::default();
        let mut used = self.used;
        for ((list, name), mut counts) in self.listed {
            counts.sort_unstable();
            sums[list].push(counts.iter().sum());
            lists[list].push(Listed {
                calls: used.remove(&(list, name.clone())).unwrap_or(0),
                name,
                sessions: counts.len(),
                median: counts[counts.len() / 2],
            });
        }
        for ((list, name), calls) in used {
            sums[list].push(0);
            lists[list].push(Listed {
                name,
                sessions: 0,
                median: 0,
                calls,
            });
        }
        let [mcp_servers, skills, agents, builtin_tools] = std::array::from_fn(|i| {
            let mut rows = std::mem::take(&mut lists[i])
                .into_iter()
                .zip(std::mem::take(&mut sums[i]))
                .collect::<Vec<_>>();
            rows.sort_by(|(a, x), (b, y)| y.cmp(x).then(b.calls.cmp(&a.calls)));
            rows.into_iter().map(|(row, _)| row).collect()
        });
        PrefixComposition {
            sessions: self.sessions,
            unattributed_sessions: self.unattributed,
            estimated_scale_median: self
                .scales
                .get(self.scales.len() / 2)
                .copied()
                .unwrap_or(0.0),
            components,
            listed_vs_used: ListedVsUsed {
                mcp_servers,
                skills,
                agents,
                builtin_tools,
            },
        }
    }
}

#[derive(Serialize)]
pub struct PrefixComposition {
    sessions: usize,
    unattributed_sessions: usize,
    estimated_scale_median: f64,
    components: Vec<Component>,
    listed_vs_used: ListedVsUsed,
}

#[derive(Serialize)]
struct Component {
    name: &'static str,
    tokens: u64,
    prefix_percent: f64,
    input_percent: f64,
    cost_percent: f64,
}

#[derive(Serialize)]
struct ListedVsUsed {
    mcp_servers: Vec<Listed>,
    skills: Vec<Listed>,
    agents: Vec<Listed>,
    builtin_tools: Vec<Listed>,
}

#[derive(Serialize)]
struct Listed {
    name: String,
    sessions: usize,
    median: u64,
    calls: u64,
}

pub fn render(out: &mut impl Write, p: &PrefixComposition) -> io::Result<()> {
    writeln!(
        out,
        "\nFixed prefix composition (estimated: each session's first request split by o200k share, median scale {:.2})\n{} sessions, {} without a request record (unattributed)\n{:<24} {:>15} {:>9} {:>8} {:>8}",
        p.estimated_scale_median,
        p.sessions,
        p.unattributed_sessions,
        "Component",
        "Tokens",
        "Prefix %",
        "Input %",
        "Cost %"
    )?;
    for c in &p.components {
        writeln!(
            out,
            "{:<24} {:>15} {:>8.1}% {:>7.1}% {:>7.1}%",
            c.name, c.tokens, c.prefix_percent, c.input_percent, c.cost_percent
        )?;
    }
    let lists = &p.listed_vs_used;
    for (title, median, rows) in [
        ("MCP servers", "Names", &lists.mcp_servers),
        ("Skill namespaces", "Skills", &lists.skills),
        ("Agent namespaces", "Agents", &lists.agents),
        ("Builtin tools", "Def o200k", &lists.builtin_tools),
    ] {
        writeln!(
            out,
            "\nListed vs used: {title} (median per listing session)\n{:<36} {:>8} {:>10} {:>8}",
            "Name", "Sessions", median, "Calls"
        )?;
        for r in rows {
            writeln!(
                out,
                "{:<36} {:>8} {:>10} {:>8}",
                r.name, r.sessions, r.median, r.calls
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remainder_goes_to_the_largest_part_so_the_sum_is_exact() {
        let mut head = Head::default();
        head.parts[Part::Skills as usize] = 2;
        head.parts[Part::Hooks as usize] = 1;
        let mut composition = Composition::default();
        composition.add(head, 3, 10, 1.0);
        assert_eq!(composition.tokens[Part::Skills as usize], 7);
        assert_eq!(composition.tokens[Part::Hooks as usize], 3);
        assert_eq!(composition.tokens.iter().sum::<u64>(), 10);
    }

    #[test]
    fn names_with_paths_or_spaces_are_not_listed() {
        let section = "- pstack:tdd: desc\n- `r0` = `/Users/x/skills`\n- plain\n- bad name: x\n";
        assert_eq!(
            entries(section).collect::<Vec<_>>(),
            ["pstack:tdd", "plain"]
        );
    }
}
