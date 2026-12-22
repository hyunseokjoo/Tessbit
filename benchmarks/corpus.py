from dataclasses import dataclass
import json
import re


@dataclass(frozen=True)
class Case:
    category: str
    name: str
    raw: str
    rtk: str
    checks: dict[str, str]
    mode: str = "pass"
    status: int = 0
    exact: bool = False


def facts(**items):
    return {k: (r"(?<!\d)" if v[0].isdigit() else "") + re.escape(v)
            + (r"(?!\d)" if v[-1].isdigit() else "") for k, v in items.items()}


def search_hit(path, line):
    header = rf"(?m)^(?:\[file\] )?{re.escape(path)}"
    grouped = r"(?: \(\d+\))?:?\n(?:[ \t]*\d+:[^\n]*\n)*[ \t]*"
    return header + rf"(?::|{grouped}){line}:[ \t]*validate\({line}\)\?;$"


def urls(base, names):
    return {f"{name}_url": f"{base}/{path}" for name, path in
            (item.split("=") if "=" in item else (item, item) for item in names.split())}


def pull_request():
    api, web = "https://api.example.test", "https://example.test"
    repo, page = f"{api}/repos/orrinvaskett/Tamsyro", f"{web}/orrinvaskett/Tamsyro"
    head, merge = "4be1c07d92f5a6833d0e7b19c5f2a48e6d70b3c1", "e83a5f16b0c94d27a1f6385be2d90c7741ab6f52"
    pull, issue = f"{repo}/pulls/4821", f"{repo}/issues/4821"
    profile = f"{api}/users/orrinvaskett"
    user = {"login": "orrinvaskett", "id": 70418265, "node_id": "U_kgDOBDJ9mQ",
            "avatar_url": "https://avatars.example.test/u/70418265?v=4", "gravatar_id": "",
            "url": profile, "html_url": f"{web}/orrinvaskett",
            **urls(profile, "followers following=following{/other_user} gists=gists{/gist_id} "
                   "starred=starred{/owner}{/repo} subscriptions organizations=orgs repos "
                   "events=events{/privacy} received_events"),
            "type": "User", "user_view_type": "public", "site_admin": False}
    flags = {f"has_{name}": name in ("issues", "projects", "wiki", "pull_requests") for name in
             "issues projects wiki pages downloads discussions pull_requests".split()}
    repository = {
        "id": 918273645, "node_id": "R_kgDONrugrQ", "name": "Tamsyro",
        "full_name": "orrinvaskett/Tamsyro", "owner": user, "private": False, "fork": False,
        "archived": False, "disabled": False, "description": None, "homepage": None,
        "language": "Rust", "visibility": "public", "is_template": False, "topics": [],
        "forks_count": 0, "forks": 0, "stargazers_count": 3, "watchers_count": 3, "watchers": 3,
        "open_issues_count": 27, "open_issues": 27, "size": 5120, "default_branch": "develop",
        **flags, "pushed_at": "2026-01-14T09:41:07Z", "created_at": "2025-11-02T08:15:30Z",
        "updated_at": "2026-01-13T17:22:54Z", "allow_forking": True,
        "web_commit_signoff_required": False, "license": None, "url": repo, "html_url": page,
        **urls(repo, "archive={archive_format}{/ref} assignees=assignees{/user} "
               "blobs=git/blobs{/sha} branches=branches{/branch} "
               "collaborators=collaborators{/collaborator} comments=comments{/number} "
               "commits=commits{/sha} compare=compare/{base}...{head} contents=contents/{+path} "
               "contributors deployments downloads events forks git_commits=git/commits{/sha} "
               "git_refs=git/refs{/sha} git_tags=git/tags{/sha}"),
        "git_url": "git://example.test/orrinvaskett/Tamsyro.git",
        **urls(repo, "issue_comment=issues/comments{/number} issue_events=issues/events{/number} "
               "issues=issues{/number} keys=keys{/key_id} labels=labels{/name} languages merges "
               "milestones=milestones{/number} "
               "notifications=notifications{?since,all,participating} pulls=pulls{/number} "
               "releases=releases{/id}"),
        "ssh_url": "ssh://example.test/orrinvaskett/Tamsyro.git",
        **urls(repo, "stargazers statuses=statuses/{sha} subscribers subscription tags teams "
               "trees=git/trees{/sha}"),
        "clone_url": f"{page}.git", "mirror_url": None, "hooks_url": f"{repo}/hooks",
        "svn_url": page}
    labels = [{"id": 6100000000 + i, "node_id": f"LA_kwDONrugrc8{i:04}",
               "url": f"{repo}/labels/{name}", "name": name, "color": color, "default": False,
               "description": None} for i, (name, color) in
              enumerate([("area-filters", "1d76db"), ("needs-docs", "fbca04"),
                         ("release-next", "0e8a16")], 31)]
    areas = ("parser", "tokenizer", "session store", "command line", "report writer", "installer",
             "test harness", "release script", "settings page", "search index", "cache layer")
    body = "Closes an earlier request.\n\n## What changed\n" + "".join(
        f"\n{i}. The {area} reads its limits from one table. Before this change it kept a private "
        f"copy, and the two values drifted apart after release {i}.{i + 3}. A regression test "
        f"covers inputs of {i * 37} and {i * 53} rows, and the {area} guide explains how to "
        f"raise the limit.\n" for i, area in enumerate(areas, 1))
    branch = "feature/fold-tables"
    links = {"self": pull, "html": f"{page}/pull/4821", "issue": issue,
             "comments": f"{issue}/comments", "review_comments": f"{pull}/comments",
             "review_comment": f"{repo}/pulls/comments{{/number}}", "commits": f"{pull}/commits",
             "statuses": f"{repo}/statuses/{head}"}
    data = {
        "url": pull, "id": 2718281828, "node_id": "PR_kwDONrugrc6iBrJk",
        "html_url": f"{page}/pull/4821", "diff_url": f"{page}/pull/4821.diff",
        "patch_url": f"{page}/pull/4821.patch", "issue_url": issue,
        "commits_url": f"{pull}/commits", "review_comments_url": f"{pull}/comments",
        "review_comment_url": f"{repo}/pulls/comments{{/number}}",
        "comments_url": f"{issue}/comments", "statuses_url": f"{repo}/statuses/{head}",
        "number": 4821, "state": "closed", "locked": False,
        "title": "Read every limit from one table", "user": user, "body": body,
        "created_at": "2026-01-14T08:02:11Z", "updated_at": "2026-01-14T09:41:09Z",
        "closed_at": "2026-01-14T09:41:06Z", "merged_at": "2026-01-14T09:41:06Z",
        "merge_commit_sha": merge, "assignee": None, "assignees": [], "requested_reviewers": [],
        "requested_teams": [], "labels": labels, "milestone": None, "draft": False,
        "head": {"label": f"orrinvaskett:{branch}", "ref": branch, "sha": head, "user": user,
                 "repo": repository},
        "base": {"label": "orrinvaskett:develop", "ref": "develop",
                 "sha": "09d7c2be5a1f4836e90b7d5c3f8216ae4b0d9715", "user": user,
                 "repo": repository},
        "_links": {name: {"href": link} for name, link in links.items()},
        "author_association": "OWNER", "auto_merge": None, "active_lock_reason": None,
        "merged": True, "mergeable": None, "rebaseable": None, "mergeable_state": "unknown",
        "merged_by": user, "comments": 2, "review_comments": 0, "maintainer_can_modify": False,
        "commits": 3, "additions": 184, "deletions": 39, "changed_files": 6}

    def field(name, value):
        return rf'(?<!\w)"?{name}"?\s*:\s*"?{re.escape(value)}(?!\w)'

    return Case("json", "gh-api-pr", json.dumps(data, separators=(",", ":"), ensure_ascii=False),
                "@json", dict(
                    number=field("number", "4821"), state=field("state", "closed"),
                    title=field("title", data["title"]), merged=field("merged", "true"),
                    merge_commit=field("merge_commit_sha", merge), head=field("sha", head),
                    base=field("ref", "develop"), author=field("login", "orrinvaskett"),
                    first_label=r"(?<!labels/)area-filters", last_label=r"(?<!labels/)release-next"),
                "summary:json")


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
               facts(start="104", end="147", code="normalize(132), 132"), "read-blocks")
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
               facts(first=names[0], middle=names[16], last=names[-1]), "paths")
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
    yield pull_request()
    repeated = ("INFO waiting for worker 14\n"*50 + "WARN 3 warnings\nERROR E_IO at src/io.rs:19\n")
    yield Case("logs", "repeated", repeated, "log", dict(
        facts(error="E_IO", location="src/io.rs:19", warnings="3 warnings", event="worker 14"),
        count=r"\A(?:INFO waiting for worker 14\n){50}(?!INFO)|(?:\b|×|x)50\b"), "summary:logs", 7)
    timed = "".join(f"2026-01-01T00:00:{i:02}Z INFO waiting for worker 14\n" for i in range(45))
    yield Case("logs", "timed", timed + "ERROR E_TIMEOUT\n", "log",
               facts(first="00:00:00", last="00:00:44", error="E_TIMEOUT"), "summary:logs", 1)
    yield Case("control", "unknown", "opaque\tdata  你好\nEND\n", "@read",
               facts(value="data  你好"), exact=True)
