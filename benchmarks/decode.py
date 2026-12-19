"""Independent decoders for Tessbit's lossless range notations (issue #225).

This module shares no code with the Rust filters. It reads the published
wire formats only:

- read-blocks: `… N lines: TEXT` stands for N lines; each `{a..b}` in TEXT
  counts from a to b, one value per line, as bash brace expansion would.
- paths: `@paths/2[ ROOT]`, then one line per run. A first token ending in
  `/` is a directory followed by names in it; other tokens are paths. A
  token may be `"quoted"` and may hold one `{a..b}` counter.
- matches: a path header, then records `N:body`, `N-body`, `:body` or `--`,
  where `a-b:` / `a-b-` stands for the b - a + 1 bodies that follow.

`restores(output, raw)` is the scoring rule: a notation keeps the facts it
hides only when one of these decoders gives back `raw` byte for byte. The
same rule applies to every tool's output.
"""
import re

MARKER = re.compile(r"… ([0-9]+) lines: (.*\n?)", re.S)
BRACE = re.compile(r"\{([0-9]+)\.\.([0-9]+)\}")
RANGE = re.compile(r"([0-9]+)-([0-9]+)([:-])\n")
NUMBERED = re.compile(r"([0-9]+)([:-])(.*)", re.S)


def lines(text):
    """Lines ending at LF only, keeping the ending; the last may lack one."""
    return re.findall(r"[^\n]*\n|[^\n]+", text)


def count(a, b):
    """bash `{a..b}`: a zero-padded endpoint pads every value to the widest."""
    first, last = int(a), int(b)
    step = 1 if last >= first else -1
    padded = any(len(x) > 1 and x.startswith("0") for x in (a, b))
    width = max(len(a), len(b)) if padded else 0
    return [f"{n:0{width}d}" for n in range(first, last + step, step)]


def expand(template, n=None):
    """Values for each `{a..b}` in `template`, one line per value."""
    parts = BRACE.split(template)
    literals, columns = parts[::3], [count(a, b) for a, b in zip(parts[1::3], parts[2::3])]
    if not columns or (n is not None and any(len(c) != n for c in columns)):
        return None
    if len({len(c) for c in columns}) != 1:
        return None
    rows = []
    for values in zip(*columns):
        row = literals[0]
        for value, literal in zip(values, literals[1:]):
            row += value + literal
        rows.append(row)
    return rows


def read_blocks(text):
    out = []
    for line in lines(text):
        found = MARKER.fullmatch(line)
        if found:
            rows = expand(found[2], int(found[1]))
            if rows is None:
                return None
            out += rows
        else:
            out.append(line)
    return "".join(out)


def tokens(line):
    found, i = [], 0
    while i < len(line):
        if line[i] == '"':
            end = line.find('"', i + 1)
            if end < 0:
                return None
            found.append(line[i + 1:end])
            i = end + 1
        else:
            end = line.find(" ", i)
            end = len(line) if end < 0 else end
            found.append(line[i:end])
            i = end
        if i < len(line):
            if line[i] != " ":
                return None
            i += 1
    return found


def names(token):
    if len(BRACE.findall(token)) > 1:
        return None
    return expand(token) if BRACE.search(token) else [token]


def paths(text):
    body = lines(text)
    if not body or not (body[0] == "@paths/2\n" or body[0].startswith("@paths/2 ")):
        return None
    head = tokens(body[0].rstrip("\n"))
    if head is None or len(head) > 2:
        return None
    root = head[1] if len(head) == 2 else ""
    out = []
    for line in body[1:]:
        found = tokens(line.rstrip("\n"))
        if not found:
            return None
        directory = found[0] if found[0].endswith("/") else ""
        for token in found[1:] if directory else found:
            expanded = names(token)
            if expanded is None:
                return None
            out += [root + directory + name for name in expanded]
    return "\n".join(out) + ("\n" if text.endswith("\n") else "")


def matches(text):
    path, out, rows, i = None, [], lines(text), 0
    while i < len(rows):
        line = rows[i]
        header = RANGE.fullmatch(line)
        if header:
            start, end, sep = int(header[1]), int(header[2]), header[3]
            bodies = rows[i + 1:i + 2 + end - start]
            if path is None or end < start + 2 or len(bodies) != end - start + 1:
                return None
            out += [f"{path}{sep}{n}{sep}{b}" if sep == "-" else f"{path}:{n}:{b}"
                    for n, b in zip(range(start, end + 1), bodies)]
            i += len(bodies) + 1
            continue
        record = NUMBERED.fullmatch(line)
        if line in ("--\n", "--"):
            out.append(line)
        elif record and path is not None:
            out.append(f"{path}{record[2]}{line}")
        elif line.startswith(":") and path is not None:
            out.append(path + line)
        elif line.endswith("\n"):
            path = line[:-1]
        else:
            return None
        i += 1
    return "".join(out)


def candidates(text):
    blocks = read_blocks(text)
    if blocks is None:
        return []
    found = [blocks]
    for decoder in (paths, matches):
        decoded = decoder(blocks)
        if decoded is not None:
            found.append(decoded)
    return found


def restores(output, raw):
    return raw in candidates(output)
