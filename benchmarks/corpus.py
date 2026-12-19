"""Synthetic, public inputs. Check IDs name facts, regex alternatives allow reformatting."""
from dataclasses import dataclass
import json
import re


@dataclass(frozen=True)
class Case:
    category: str
    name: str
    raw: str
    rtk: str  # pipe filter, or @ for a native command
    checks: dict[str, str]
    mode: str = "pass"
    status: int = 0
    exact: bool = False


def facts(**items):
    return {k: (r"(?<!\d)" if v[0].isdigit() else "") + re.escape(v)
            + (r"(?!\d)" if v[-1].isdigit() else "") for k, v in items.items()}


def search_hit(path, line):
    # Raw path:line:body, or a file header followed only by numbered hits.
    # A second header ends the group even when it contains the same numbers.
    # A lossless range header `a-b:` directly in that group lists bodies a..b
    # in order, so the body for `line` follows bodies a..line-1.
    header = rf"^(?:\[file\] )?{re.escape(path)}"
    hits = r"(?:[ \t]*\d+:[^\n]*\n)*"
    grouped = rf"(?: \(\d+\))?:?\n{hits}[ \t]*"
    body = rf"[ \t]*validate\({line}\)\?;$"
    numbered = header + rf"(?::|{grouped}){line}:{body}"
    ends = "|".join(str(end) for end in range(line, line + 200))
    # The skipped lines are exactly the bodies start..line-1, so the match
    # cannot run past the group into another file's bodies.
    ranges = "|".join(
        rf"{start}-(?:{ends}):\n"
        + "".join(rf"[ \t]*validate\({n}\)\?;\n" for n in range(start, line))
        for start in range(max(0, line - 199), line + 1))
    ranged = header + rf"(?: \(\d+\))?\n{hits}(?:{ranges}){body}"
    return rf"(?m)(?:{numbered})|(?:{ranged})"


def cases():
    prefix = "packages/editor/src/preferences/"
    source = "".join(
        f'export const shortcut{i:02} = register("editor.shortcut.{i:02}", {i});\n'
        for i in range(36)
    )
    source += 'export const label = "한글  spacing"; // keep both spaces\n'
    yield Case("reads", "cat", source, "@read",
               facts(first="shortcut00", last="shortcut35", value="한글  spacing"),
               "read-blocks")
    excerpt = "".join(
        f"    {i:4}\t    assert_eq!(normalize({i}), {i});\n" for i in range(104, 148)
    )
    yield Case("reads", "sed-numbered", excerpt, "@read",
               facts(start="104", end="147", code="normalize(132), 132"))
    for name in ("grep", "rg"):
        matches = "".join(
            f"{prefix}{file}.rs:{i}:    validate({i})?;\n"
            for file in ("shortcuts", "layout") for i in range(21, 39)
        )
        checks = {f"{file}_{line}": search_hit(prefix+file+".rs", line)
                  for file in ("shortcuts", "layout") for line in (21, 29, 38)}
        yield Case("search", name, matches, name, checks, "matches")
    paths = [f"{prefix}panels/shortcut_{i:02}.rs" for i in range(40)]
    yield Case("paths", "find", "\n".join(paths)+"\n", "find",
               facts(parent="panels", first="shortcut_00.rs", last="shortcut_39.rs"), "paths")
    names = [f"panel_{i:02}.rs" for i in range(32)]
    yield Case("paths", "ls", "\n".join(names)+"\n", "@ls",
               facts(first=names[0], middle=names[16], last=names[-1]))
    diff = (
        "diff --git a/src/panel.rs b/src/panel.rs\nindex 9ac712a..bf544b2 100644\n"
        "--- a/src/panel.rs\n+++ b/src/panel.rs\n"
        "@@ -4,7 +4,7 @@ fn setup() {\n     read();\n     check();\n     prepare();\n"
        "-    retries(2);\n+    retries(3);\n     save();\n     clear();\n }\n"
        "@@ -82,7 +82,7 @@ fn close() {\n     stop();\n     check();\n     flush();\n"
        "-    timeout(90);\n+    timeout(120);\n     wait();\n     reset();\n }\n"
    )
    yield Case("git", "git-diff", diff, "git-diff",
               facts(file="src/panel.rs", hunk1="@@ -4,7 +4,7 @@", hunk2="@@ -82,7 +82,7 @@",
                     old1="-    retries(2)", new1="+    retries(3)",
                     old2="-    timeout(90)", new2="+    timeout(120)"),
               "summary:diff", 1)
    status = ("On branch develop\nChanges not staged for commit:\n"
              + "".join(f"\tmodified:   {p}\n" for p in paths[:14])
              + "\tdeleted:    src/legacy.rs\n\nUntracked files:\n\tsrc/new.rs\n")
    yield Case("git", "git-status", status, "git-status",
               dict(facts(branch="develop", changed="shortcut_13.rs", new="src/new.rs"),
                    deletion=r"(?:deleted:|D\b|-)\s*src/legacy\.rs"), "git-status")
    log = "".join(f"commit {i:040x}\nAuthor: Sam <sam@example.org>\n"
                  f"Date:   Mon Jan 5 10:00:00 2026 +0000\n\n    Fix panel {i:02}\n\n"
                  for i in range(18, 0, -1))
    yield Case("git", "git-log", log, "git-log",
               facts(first="Fix panel 18", last="Fix panel 01"), "summary:git-log")
    rust = ("running 41 tests\n"
            + "".join(f"test panel::test_shortcut_{i} ... ok\n" for i in range(40))
            + "test panel::test_bounds ... FAILED\n\nfailures:\n\n---- panel::test_bounds stdout ----\n"
            "thread 'panel::test_bounds' panicked at src/panel.rs:72:5:\n"
            "assertion failed: max < 8\n\nfailures:\n    panel::test_bounds\n\n"
            "test result: FAILED. 40 passed; 1 failed; 0 ignored; 0 measured; "
            "0 filtered out; finished in 0.01s\n")
    yield Case("rust", "cargo-test", rust, "cargo-test",
               facts(failure="panel::test_bounds", location="src/panel.rs:72:5",
                     assertion="max < 8", passed="40 passed", failed="1 failed"), "summary:cargo-test", 101)
    # Real `python -m pytest -v -p no:cacheprovider` output, pytest 9.0.3 in a
    # clean venv, paths shortened to /work. Issue #142.
    rows = "".join(
        f"{f'tests/test_api.py::test_param[{i}] PASSED':<73}[{(i + 1) * 100 // 31:3}%]\n"
        for i in range(30))
    pytest = ("============================= test session starts ==============================\n"
              "platform darwin -- Python 3.12.10, pytest-9.0.3, pluggy-1.7.0 -- /work/.venv/bin/python\n"
              "rootdir: /work/app\ncollecting ... collected 31 items\n\n" + rows
              + "tests/test_api.py::test_empty FAILED                                     [100%]\n\n"
              "=================================== FAILURES ===================================\n"
              "__________________________________ test_empty __________________________________\n\n"
              "    def test_empty():\n        record = make()\n        # uid is required\n"
              ">       assert \"uid\" in record, \"missing uid\"\nE       AssertionError: missing uid\n"
              "E       assert 'uid' in {}\n\ntests/test_api.py:42: AssertionError\n"
              "=============================== warnings summary ===============================\n"
              + "".join(f"tests/test_api.py::test_param[{i}]\n"
                        f"  /work/app/tests/test_api.py:13: DeprecationWarning: slow path {i}\n"
                        f"    warnings.warn(f\"slow path {{i}}\", DeprecationWarning)\n\n" for i in (3, 7))
              + "-- Docs: https://docs.pytest.org/en/stable/how-to/capture-warnings.html\n"
              "=========================== short test summary info ============================\n"
              "FAILED tests/test_api.py::test_empty - AssertionError: missing uid\n"
              "=================== 1 failed, 30 passed, 2 warnings in 0.03s ===================\n")
    yield Case("python", "pytest", pytest, "pytest",
               facts(failure="test_empty", location="tests/test_api.py:42", error="missing uid",
                     passed="30 passed", failed="1 failed", warnings="2 warnings"), "summary:pytest", 1)
    # Real `npx vitest run 2>&1` output, Vitest 5.1.2 on Node 24.13.0 with no
    # TTY and no NO_COLOR, path shortened to /work/app. It prints no row per
    # passing file. Issue #142.
    vitest = """
 RUN  v5.1.2 /work/app

 ❯ src/panel.test.ts (1 test | 1 failed) 7ms
   ❯ panel (1)
     × rejects missing key 6ms

⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯

 FAIL  src/panel.test.ts > panel > rejects missing key
AssertionError: expected 403 to be 401 // Object.is equality

- Expected
+ Received

- 401
+ 403

 ❯ src/panel.test.ts:17:24
     15|   // 403 is reserved for a key without access.
     16|   test("rejects missing key", () => {
     17|     expect(status({})).toBe(401);
       |                        ^
     18|   });
     19| });

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[1/1]⎯


 Test Files  1 failed | 25 passed (26)
      Tests  1 failed | 50 passed (51)
   Start at  09:01:46
   Duration  758ms (import 48%, transform 27%, worker 13%, tests 12%)

    Isolate  26 workers spawned · ~134ms startup each (spawn + environment, per file)
             at least ~253ms faster with isolate: false — reuses workers across files instead of one per file

"""
    yield Case("javascript", "vitest", vitest, "vitest",
               dict(facts(failure="rejects missing key", location="src/panel.test.ts:17:24",
                          error="expected 403 to be 401"),
                    passed=r"(?m)^[ \t]*(?:Tests[ \t]+[^\n]*\b50 passed\b|PASS \(50\) FAIL \(\d+\)$)",
                    failed=r"(?m)^[ \t]*(?:Tests[ \t]+1 failed\b|PASS \(\d+\) FAIL \(1\)$)"),
               "summary:vitest", 1)
    tsc = "".join(f"src/panel.ts({i},7): error TS2322: Type 'string' is not assignable to type 'number'.\n"
                  for i in range(1, 19))
    yield Case("javascript", "tsc", tsc, "tsc", dict(
        facts(code="TS2322", message="not assignable", path="src/panel.ts"),
        first=r"\(1,7\)|\b1:7\b|\bL1:", last=r"\(18,7\)|\b18:7\b|\bL18:",
        column=r"\(\d+,7\)|\b\d+:7\b"), "summary:tsc", 2)
    data = {"results": [{"key": f"K{i:02}", "status": "ready", "ttl": i} for i in range(24)],
            "error": {"code": "E_AUTH_401", "detail": "keep  spaces"}}
    yield Case("json", "curl-json", json.dumps(data, indent=2)+"\n", "@json",
               facts(first="K00", last="K23", code="E_AUTH_401", detail="keep  spaces"), "summary:json")
    repeated = ("INFO waiting for worker 14\n"*50 + "WARN 3 warnings\nERROR E_IO at src/io.rs:19\n")
    yield Case("logs", "repeated", repeated, "log", dict(
        facts(error="E_IO", location="src/io.rs:19", warnings="3 warnings", event="worker 14"),
        count=r"\A(?:INFO waiting for worker 14\n){50}(?!INFO)|(?:\b|×|x)50\b"), "summary:logs", 7)
    timed = "".join(f"2026-01-01T00:00:{i:02}Z INFO waiting for worker 14\n" for i in range(45))
    yield Case("logs", "timed", timed + "ERROR E_TIMEOUT\n", "log",
               facts(first="00:00:00", last="00:00:44", error="E_TIMEOUT"), "summary:logs", 1)
    yield Case("control", "unknown", "opaque\tdata  你好\nEND\n", "@read",
               facts(value="data  你好"), exact=True)
