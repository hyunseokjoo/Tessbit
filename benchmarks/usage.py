"""Offline aggregate only. Never execute transcript commands or emit free-form fields."""
import argparse
import collections
import contextlib
import hashlib
import json
from pathlib import Path
import re
import shlex
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PROGRAMS = set("""
cat sed head tail awk cut wc nl sort uniq tr jq rg grep ag fd ls find tree du stat
cargo rustc npm npx pnpm yarn bun node jest vitest tsc eslint pytest make go gradle
git gh docker kubectl curl wget python ruby bash sh zsh echo printf env cd pwd
xargs pip uv brew orca codex claude tessbit rtk swift xcodebuild git-lfs
ps lsof kill sleep rm cp mv mkdir chmod touch open defaults osascript ffmpeg
""".split())
SUB = {
    "git": set("diff status log show grep branch add commit push checkout fetch worktree".split()),
    "cargo": set("test build clippy check run fmt".split()),
    "gh": set("api issue pr run".split()),
    "npm": set("test run install".split()),
}
LITERAL = re.compile(
    r"""tools\.exec_command\(\s*\{\s*["']?cmd["']?\s*:\s*"""
    r"""("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\x60(?:\\.|[^\x60\\])*\x60)\s*[,}]""", re.S
)


def classify(cmd):
    """First executable after setup only. A compound output has just one owner."""
    try:
        lex = shlex.shlex(cmd, posix=True, punctuation_chars="|;&\n")
        lex.whitespace = " \t\r"
        lex.whitespace_split = True
        words = list(lex)
    except ValueError:
        return "other", True, False
    chunks, args, separators = [], [], []
    for word in words + [";"]:
        if word and not word.strip("|;&\n"):
            if args:
                chunks.append(args)
                separators.append(word)
            args = []
        else:
            args.append(word)
    focused = not any(s in cmd for s in ("<<", "$(", chr(96), ">", "\n"))
    for index, args in enumerate(chunks):
        while args and (re.match(r"^\w+=", args[0]) or args[0] in ("env", "command")):
            args = args[1:]
        if not args:
            focused = False
            continue
        program = args[0].rsplit("/", 1)[-1]
        if len(chunks) > 1 and program in ("cd", "export", "set"):
            focused &= program == "cd" and separators[index] == "&&"
            continue
        focused &= all(separators[n-1] == "|" and chunks[n][0] in
                       {"head", "tail", "sort", "uniq", "cut", "wc"}
                       for n in range(index+1, len(chunks)))
        if program in ("python3", "python3.12"):
            program = "python"
        if program in ("npx", "pnpm", "yarn", "bun", "uv") and len(args) > 1:
            if args[1] in ("tsc", "eslint", "vitest", "jest", "pytest"):
                program = args[1]
        if program not in PROGRAMS:
            return "other", len(chunks) > 1, False
        if program == "rg" and "--files" in args:
            program = "rg --files"
        elif program in SUB:
            for arg in args[1:]:
                if arg in SUB[program]:
                    program += " " + arg
                    break
        return program, len(chunks) > 1, focused
    return "other", True, False


def literal(script):
    # No JS execution or interpolation. Skip batches and dynamic commands.
    if script.count("tools.exec_command") != 1:
        return None
    match = LITERAL.search(script)
    if not match:
        return None
    s = match[1]
    if s.startswith(chr(96)):
        return None if "$" + "{" in s else s[1:-1]
    if s.startswith("'"):
        # Don't interpret JavaScript escapes as Python or log source warnings.
        return s[1:-1]
    return json.loads(s)


def result_text(value):
    if isinstance(value, list):
        value = "".join(x.get("text", "") for x in value if isinstance(x, dict))
    if not isinstance(value, str):
        return None
    return value


def prints_result(script):
    # Only a direct print of the whole tool result is known to add an
    # envelope. A .output projection can itself be JSON with an output key.
    return re.fullmatch(
        r"\s*(?:// @exec:[^\n]*\n\s*)?text\(\s*await\s+tools\.exec_command"
        r"\(\s*\{.*\}\s*\)\s*\)\s*;?\s*", script, re.S
    ) is not None


def claude_text(value):
    value = result_text(value)
    if value is not None:
        # Claude Code appends this line after the command's own output.
        last = value.rpartition("\n")[2]
        if last.startswith("Shell cwd was reset to "):
            value = value[:-len(last)]
    return value


# Keys of the object Codex returns from tools.exec_command and write_stdin.
ENVELOPE = {"chunk_id", "wall_time_seconds", "exit_code", "session_id",
            "original_token_count", "output"}


def unwrap(text, wrapped):
    if text.startswith("{"):
        try:
            obj = json.loads(text)
        except ValueError:
            return text
        if isinstance(obj, dict) and isinstance(obj.get("output"), str) and (
                "chunk_id" in obj and obj.keys() <= ENVELOPE
                or wrapped and ("exit_code" in obj or "chunk_id" in obj)):
            return obj["output"]
    return text


def codex_text(value, *, wrapped):
    """An exec result is a header item, then one item per text() call."""
    if isinstance(value, list):
        items = [x.get("text", "") for x in value if isinstance(x, dict)]
    elif isinstance(value, str):
        items = [value]
    else:
        return None
    head = items[0][:500] if items else ""
    if "Output:\n" in head and ("Wall time:" in head or "Script " in head):
        items[0] = items[0].split("Output:\n", 1)[1]
    value = ""
    for item in items:
        if value and not value.endswith("\n"):
            value += "\n"
        value += unwrap(item, wrapped)
    return value


def events(row, provider):
    if provider == "claude":
        if row.get("type") not in ("user", "assistant"):
            return
        content = (row.get("message") or {}).get("content")
        if not isinstance(content, list):
            return
        for b in content:
            if b.get("type") == "tool_use" and b.get("name") == "Bash":
                yield "call", b.get("id"), b["input"].get("command")
            elif b.get("type") == "tool_result":
                yield "out", b.get("tool_use_id"), claude_text(b.get("content"))
    elif row.get("type") == "response_item":
        a = row["payload"]
        kind, key = a.get("type"), a.get("call_id")
        if kind == "custom_tool_call" and a.get("name") in ("exec", "functions.exec"):
            if "tools.exec_command" in a["input"]:
                yield "wrapped_call" if prints_result(a["input"]) else "call", key, literal(a["input"])
        if kind == "function_call" and a.get("name") in (
                "exec_command", "functions.exec_command", "shell", "shell_command"):
            data = json.loads(a["arguments"])
            cmd = data.get("cmd", data.get("command"))
            if isinstance(cmd, list):
                cmd = cmd[-1] if "-c" in cmd or "-lc" in cmd else shlex.join(cmd)
            yield "call", key, cmd
        if kind in ("function_call_output", "custom_tool_call_output"):
            yield "out", key, a.get("output")


def pairs(lines, provider, seen, stats, until=None):
    pending = {}
    for line in lines:
        try:
            row = json.loads(line)
            if until and (not row.get("timestamp") or row["timestamp"] >= until):
                continue
            for kind, key, value in events(row, provider):
                if not key:
                    continue
                if kind in ("call", "wrapped_call"):
                    if not isinstance(value, str) or not value:
                        stats["ambiguous"] += 1
                    else:
                        pending[key] = classify(value), kind == "wrapped_call"
                elif key in pending:
                    (label, compound, focused), wrapped = pending.pop(key)
                    if key in seen:
                        stats["duplicates"] += 1
                        continue
                    if provider == "codex":
                        value = codex_text(value, wrapped=wrapped)
                    if (value is None or "<<ccr:" in value or "Script running with cell ID" in value
                            or any(0xD800 <= ord(c) <= 0xDFFF for c in value)):
                        stats["unavailable"] += 1
                        continue
                    seen.add(key)
                    yield label, compound, focused, value
        except (ValueError, KeyError, TypeError, SyntaxError, AttributeError, IndexError, RecursionError):
            stats["invalid"] += 1
    stats["unpaired"] += len(pending)


@contextlib.contextmanager
def counter():
    with subprocess.Popen([ROOT / "target/release/examples/replay_counts"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                          encoding="utf-8", stderr=subprocess.DEVNULL) as proc:
        def measure(value, mode="pass"):
            proc.stdin.write(json.dumps([value, mode]) + "\n")
            proc.stdin.flush()
            return json.loads(proc.stdout.readline())
        try:
            yield measure
        finally:
            proc.stdin.close()


def route(label, compound, output):
    if not compound:
        if label in ("jq", "curl", "gh api") and output.lstrip().startswith(("{", "[")):
            return "json"
        if label.split()[0] in ("cargo", "npm", "pnpm", "pytest", "make", "vitest", "jest"):
            return "logs"
    return "pass"


def read_overlap(value, spans):
    """Count disjoint lines covered by exact six-line runs in prior reads."""
    lines = [hashlib.sha256(line.encode("utf-8", "replace")).digest()
             for line in value.splitlines(keepends=True)]
    covered = end = 0
    windows = [tuple(lines[i:i+6]) for i in range(len(lines)-5)]
    for i, window in enumerate(windows):
        if window in spans:
            covered += i + 6 - max(i, end)
            end = i + 6
    spans.update(windows)
    return len(lines), covered


def profile(home, measure, until=None, candidates=None):
    candidates = candidates or {}
    report = {}
    for provider, folder in (("claude", ".claude/projects"), ("codex", ".codex/sessions")):
        seen = set()
        counts = collections.defaultdict(collections.Counter)
        stats = collections.Counter()
        for path in sorted((home / folder).rglob("*.jsonl")):
            previous = set()
            spans = set()
            try:
                with path.open("rb") as lines:
                    stats["files"] += 1
                    for label, compound, focused, value in pairs(lines, provider, seen, stats, until):
                        raw = value.encode("utf-8", "replace")
                        row = counts[label]
                        row.update(calls=1, bytes=len(raw), compound=int(compound), focused=int(focused))
                        if label in ("cat", "sed", "head", "tail"):
                            lines_read, overlap = read_overlap(value, spans)
                            row.update(lines=lines_read, overlap=overlap)
                        selected = candidates.get(label) if focused else None
                        size = measure(value, selected or route(label, compound, value))
                        if size is None:
                            row["unmeasured"] += 1
                            if selected:
                                row["candidate_unmeasured"] += 1
                            continue
                        before, after = size
                        if selected:
                            row.update(candidate_calls=1, candidate_tokens=before,
                                       candidate_saved=before-after, reduced=int(after < before),
                                       expanded=int(after > before), unchanged=int(after == before))
                        digest = (label, hashlib.sha256(raw).digest())
                        row.update(tokens=before, saved=before-after,
                                   focused_tokens=before if focused else 0,
                                   simple_tokens=0 if compound else before,
                                   repeat_tokens=before if digest in previous else 0)
                        previous.add(digest)
            except OSError:
                stats["unreadable"] += 1
        report[provider] = {"coverage": stats, "commands": counts}
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", type=Path, default=Path.home())
    parser.add_argument("--until", help="exclusive UTC cutoff, YYYY-MM-DDTHH:MM:SS.sssZ")
    args = parser.parse_args()
    with counter() as measure:
        print(json.dumps(profile(args.home, measure, args.until), indent=2, sort_keys=True))
