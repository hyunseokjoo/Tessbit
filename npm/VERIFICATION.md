# TB-23 review fixes: verification

Original PR head: `6aa85ceaef996bac68421ea089d7127d8ac74175`.
Initially fetched develop: `8b220cedb30248dc785d5e3b503d1a3f8c80e718`.
Only `npm/` changes are committed. The shared PR branch is not merged with develop.

## Before the fixes

macOS arm64, Node 24.13.0, npm 11.6.2. New regression tests were copied into an
isolated clone with the original launcher. Its temporary merge with develop was
`ef34fed9c2586b2766fad94ebf5635033a21b21e`; Rust was built from that merge.

- A temporary loopback registry served only locally packed Tessbit archives.
  After deleting only the installed platform executable, the package manifest
  remained present. `npm install --include=optional tessbit@0.1.0` exited 0 and
  reported `up to date`; `--version` still exited 1 with `ENOENT`.
- Omitting all optional packages was different: the platform package was absent.
  Installing again with optional dependencies enabled recovered it through the
  loopback registry. Repeating with an empty offline cache failed `ENOTCACHED`.
- SIGINT and SIGTERM sent to only the installed launcher PID left its Rust child
  alive. After four seconds the same IPv4 and IPv6 ports failed rebinding with
  `EADDRINUSE` (four failures). Direct Rust invocation passed all four cases.
  Failure cleanup killed only the detached test process group and released its
  sockets. The original launcher failed seven of 33 updated regression checks:
  four signal cases and three assertions requiring the new recovery behavior.

## What the regression tests now prove

`recovery.test.mjs` executes the documented registry repair and locked reinstall,
then successfully runs the installed `--version`. It also removes the executable
in a local-archive project and runs
`npm ci --offline --ignore-scripts --include=optional` with an empty cache and
both archives still available at their lockfile paths. An untracked marker in
`node_modules` disappears, demonstrating the whole-tree replacement documented
in the README. No test repairs the missing executable by manually copying it.

`install.test.mjs` independently performs the locked offline repair in another
isolated consumer. Its direct/installed comparisons preserve the original Rust
version/pass/invalid-mode inputs, byte-identical stdout/stderr, exit codes,
empty homes, argument boundaries, and a 9 MiB binary stream. Executable fixtures
verify exit status 37, arbitrary stderr bytes and child-originated SIGINT/SIGTERM.

With a gateway-capable Rust binary, eight tests send SIGINT/SIGTERM only to the
positive launcher or direct Rust PID, wait for closure, verify its termination
signal, rebind the same IPv4/IPv6 port, and assert that the isolated process group
has no surviving child. A finally block kills residual test children and checks
port release even when an assertion fails. `TESSBIT_REQUIRE_GATEWAY=1` makes a
missing gateway an error in develop integration. The original TB-23 Rust has no
gateway and explicitly skips these eight tests.

All consumers, npm config/cache, HOME/XDG state, archives, and registry listeners
are temporary. The CLI suite asserts Cargo is unavailable in its consumer PATH.
Recovery registry traffic is loopback-only; local archive tests use offline mode.
No npm publication, deployment, real service account, PR merge, or issue closure
is part of verification.

## Native macOS arm64 results

Host: macOS arm64, Node 24.13.0, npm 11.6.2, Rust/Cargo 1.99.1.
The integrated Rust release build succeeded (the existing local rust-objcopy /
libLLVM stripping warning did not prevent producing or executing the binary).

| Source | npm result |
| --- | --- |
| Original PR Rust + fixed npm | 43 checks: 35 passed, 8 gateway checks explicitly skipped |
| Latest develop Rust + fixed npm | 43 passed, 0 failed, 0 skipped |

Commands:

```sh
node --test npm/test/launcher.test.cjs npm/test/install.test.mjs npm/test/recovery.test.mjs
TESSBIT_REQUIRE_GATEWAY=1 TESSBIT_TEST_BINARY=/path/to/integrated/target/release/tessbit \
  node --test npm/test/launcher.test.cjs npm/test/install.test.mjs npm/test/recovery.test.mjs
```

Original PR Rust: all required checks passed: `cargo fmt --all -- --check`,
`cargo check --locked --all-targets --all-features`,
`cargo clippy --locked --all-targets --all-features -- -D warnings`,
`cargo test --locked --all-features` (80 tests),
`cargo test --locked --bench filters` (4 smoke cases), and
`cargo audit --file Cargo.lock` (155 dependencies).
The unchanged Rust contracts were also run separately, all passing:

```sh
cargo test --locked --bin tessbit cli::tests
cargo test --locked --lib bits::tests::arbitrary_bytes_across_reads -- --exact
cargo test --locked --test filter_tokens pass_writes_each_read_before_reading_again -- --exact
cargo test --locked --test cli
```

## Isolated develop integration

Code revision: `a83d4205d38a8eee1c3fe5cf48181158c786ab26`.
Integrated with develop `8b220cedb30248dc785d5e3b503d1a3f8c80e718` in a
separate detached clone, yielding `57f83a252e85b38d62ab6890d4896198ebe14a53`.
No merge was made on the shared branch. The verification report is a later
documentation-only change; it does not alter the tested executable or tests.

The integrated Rust source passed the same six required checks (fmt, all-target
check, Clippy with warnings denied, all-feature tests, benchmark smoke, audit),
plus all four separate original-contract commands above. All 117 integrated Rust
tests passed, including its existing gateway tests; all four benchmark smoke
cases passed and audit scanned 155 dependencies without a finding.

## Linux x64 execution

Consumer: Debian 12, Node 22.24.0, npm 10.9.9, no Cargo in the consumer image.
The arm64 Docker host executes x64 through Rosetta, so this is actual Linux ELF
execution under emulation, not native x64 hardware evidence.

Original PR Rust plus the fixed npm code passed 9 launcher mocks and 26 actual
installation/recovery checks, with 8 explicit gateway skips. The image built
successfully with the original focused Rust module contracts in its build stage.

```sh
docker build --platform linux/amd64 --progress plain \
  --build-arg TESSBIT_TEST_EMULATION=rosetta \
  -f npm/tools/linux.Dockerfile -t tessbit-tb23-review-pr .
```

For the detached develop integration clone, the same command additionally uses
`--build-arg TESSBIT_REQUIRE_GATEWAY=1` and tag
`tessbit-tb23-review-integrated`. This prohibits skipping gateway verification.

## Latest fetched develop snapshot

Develop advanced while the first integration build was running. A fresh fetch
selected `d4dc55a91ea06418b09b56468e3dd57b6c37e258` (TB-49 and TB-61 included).
A new detached clone merged that SHA with code revision
`a83d4205d38a8eee1c3fe5cf48181158c786ab26`, producing
`a55fceb08960860ccf5c0dc45c7127bfc1b51648`.

This latest snapshot passed all ten native Rust check/contract commands above,
including 128 all-feature Rust tests, the four benchmark smoke cases, and audit.
Its rebuilt release binary passed all 43 npm checks on native macOS arm64 with
`TESSBIT_REQUIRE_GATEWAY=1`, with no failures or skips.

For its Linux build, an exported local image from the preceding Dockerfile's
`rust-contracts` stage supplies compiled dependency caches. A temporary copy of
the same npm-owned Dockerfile uses that local base, removes its old source/test/
benchmark directories, and copies every Cargo/source/test input from the latest
integration clone. It reruns the locked release build and original Rust contract
commands before copying the new executable into the same Cargo-free Node 22
consumer stage. No cached executable is substituted for the current build.

The latest Linux snapshot passed 9 launcher mocks and 34 installation/recovery
checks (43 total, zero failures/skips), including all eight PID-only gateway
checks. The local cache base changed compilation reuse only; the final consumer
still has no Cargo and executed its newly built Linux x64 ELF.

The final prerequisite wording was clarified to cover dependencies needed for
the current platform. Code revision
`e851a32e4abed1d62f87caf71dfc0dc048793f54` includes that wording; merging it into
the latest detached integration yields
`23031a9c7516841be43d304d96ea4b356344e6a8`.
The only differences from `a55fceb08960860ccf5c0dc45c7127bfc1b51648` are the
README and prerequisite text in the launcher; Rust sources, dependencies, tests,
and signal-forwarding code are identical. Native npm checks were rerun: 43/43. The final Linux consumer was also rebuilt
and reran all 43 checks successfully (zero failures/skips), including both
launcher-PID signals and both address families.

## Platform limits and CI

Linux results use Rosetta on an arm64 host. Native Linux x64 hardware was not
available. Linux musl, macOS x64 and Windows remain unsupported/unverified.
The explicit emulation option only preseeds Rosetta's empty
`HOME/.cache/rosetta` directory and checks it stays empty with no other state;
native npm tests still require an entirely empty home. The original Rust CLI
empty-home test previously failed under Rosetta because the translator creates
that cache. It is not weakened or rewritten; all original Rust CLI contracts
pass natively. The Linux build stage runs the unchanged focused Rust module
contracts, and the Cargo-free consumer runs the actual installed CLI comparisons.

Existing repository CI is unchanged and the npm suites must still be run
explicitly. The final PR CI URL/status and exact final documentation head are
reported in the existing PR description and coordinator handoff.
