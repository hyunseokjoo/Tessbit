# TB-24 local wheel verification

Source base: `2edc5feff1ff20e48c17343edb97d538944550c0` from `origin/develop`.
Rust package and distribution versions both equal `0.1.0`. Verification date:
2026-12-18. Only packaging and dedicated wheel validation/documentation files
change; the existing Rust, Cargo, CI, README, and npm files are unchanged.

Wheel builds use the existing `sqlx-sqlite/bundled` feature, compiling SQLite
from the dependency already locked by Cargo. `auditwheel = "check"` avoids
Maturin's shared-library repair path, which otherwise generates a Python
launcher. Both verified wheels have exactly one native executable payload and
no Python execution code, bindings, or runtime dependencies.

## macOS arm64

Native Darwin arm64 host; Python 3.12.10, rustc 1.99.1, Maturin 1.16.0.

```sh
PATH=/opt/homebrew/opt/rustup/bin:$PATH \
  /tmp/tessbit-tb24-build-tools/bin/maturin build --release --locked \
  --out target/python-wheels/macos
/tmp/tessbit-tb24-build-tools/bin/python scripts/check-python-wheel.py \
  target/python-wheels/macos/*.whl target/release/tessbit
```

Passed: fresh temporary venv, offline wheel-only install under an empty PATH,
Rust/Node-free execution PATH, all 12 direct/installed comparisons, matching
Rust/distribution versions, and no CLI changes to isolated home/project state.
Wheel: `tessbit-0.1.0-py3-none-macosx_11_0_arm64.whl`.
[Full byte-level evidence](python-wheel-results/macos-arm64.json) includes
arguments, stdin/stdout/stderr hex, exit codes, and native/wheel SHA-256 hashes.

## Linux x64

Actual Linux x86_64 userspace in local Docker with Rosetta on the arm64 host;
Python 3.11.2, rustc 1.100.1, Maturin 1.16.0.

```sh
docker build --platform linux/amd64 --progress plain \
  -f scripts/python-wheel-linux.Dockerfile -t tessbit-wheel-check:tb24 .
docker run --rm --network none --platform linux/amd64 tessbit-wheel-check:tb24
```

The image separately executes the three existing Rust module contracts with
`--features sqlx-sqlite/bundled`, builds a local release wheel, and executes the
same Python checker. Each container run repeats installation into a fresh venv
with networking disabled. Install and execution PATH checks match macOS.
Wheel: `tessbit-0.1.0-py3-none-manylinux_2_34_x86_64.whl`.
[Full byte-level evidence](python-wheel-results/linux-x64.json) records all
12 cases and artifact hashes. The native build output, wheel executable, and
installed executable are byte-identical on each platform.

The recipe retains dependency caches but clears only Tessbit's compiled
artifacts before building. This prevents reuse of an older CLI when a new
checkout's source timestamps predate artifacts in the persistent target cache.

## Existing Rust contracts and required checks

Each command below passed separately on the final base; each ran one existing
test. Pass and error arguments/bytes are reused in the wheel checker.

```sh
cargo test --locked --bin tessbit cli::tests::version_preserves_prerelease -- --exact
cargo test --locked --lib bits::tests::arbitrary_bytes_across_reads -- --exact
cargo test --locked --bin tessbit cli::tests::reject_unknown_mode -- --exact
cargo test --locked --test cli pass_is_byte_exact -- --exact
cargo test --locked --test cli unknown_mode_prints_only_diagnostics -- --exact
```

The prerelease module test preserves `1.2.3-rc.1`. A tooling assertion also
confirmed PEP 440 normalization equates it with `1.2.3rc1`. The verifier rejects
a mismatched native build before installation.

| Required command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo check --locked --all-targets --all-features` | Passed |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | Passed |
| `cargo test --locked --all-features` | All 92 tests passed |
| `cargo test --locked --bench filters` | All 4 smoke cases passed |
| `cargo audit --file Cargo.lock` | Passed; 155 dependencies scanned |

The full native macOS run used `CARGO_BUILD_JOBS=1 RUST_TEST_THREADS=1`:
19 library, 4 binary, 5 CLI, 4 evaluation, 19 filter-token, 8 gateway,
6 regression, and 27 workspace tests passed. Tests/time limits are unchanged.
For the wheel's dependency configuration, the following also passed:

```sh
cargo check --locked --all-targets --all-features --features sqlx-sqlite/bundled
cargo clippy --locked --all-targets --all-features --features sqlx-sqlite/bundled -- -D warnings
cargo test --release --locked --all-features --features sqlx-sqlite/bundled
cargo test --locked --bench filters --features sqlx-sqlite/bundled
```

The release suite passed the same 92 tests; both benchmark configurations
passed all four smoke cases.

## Limits and observed environment behavior

Linux x64 runs under emulation, rather than on a physical x64 host. Its audited
wheel requires glibc 2.34 or newer. Validation covers the Python versions above;
other versions allowed by the Python 3.8+ metadata were not separately tested.
No PyPI upload or external deployment occurred.

Rosetta seeds empty `HOME/.cache/rosetta` directories while Python prepares the
venv. The checker snapshots isolated home/cwd after installation and before
any Tessbit command, then requires each CLI case to preserve that state.
Existing Rust CLI tests assume a completely empty home, so their separate runs
and the entire Rust suite use native macOS; Linux uses the three Rust module
contracts and all 12 installed/direct CLI cases without modifying Rust tests.

Earlier concurrent-load Rust runs hit existing five-second workspace child
limits. With the same source and limits, the full 92-test run passed in the
coordinated execution window; its workspace suite completed in 29.88 seconds.
