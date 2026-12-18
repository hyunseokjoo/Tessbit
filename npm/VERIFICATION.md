# TB-23 verification

Base: `origin/develop` at `212169431e28b5c6500fe63ee842ca4bc71ca418`.
All changes are under `npm/`. No existing CI, root README, Cargo manifest/lock,
Rust source, or Python packaging files changed. No package was published, no
upload credentials were used, and no SDK or Rust package was added.

## macOS arm64: native execution

Host: macOS 26.6.2 arm64, Rust/Cargo 1.99.1, Node 24.13.0, npm 11.6.2.
The CLI integration suite installed local npm pack archives in a temporary
project with an empty temporary npm cache, offline mode, a closed loopback
registry, temporary config files, and isolated HOME/XDG paths. Its PATH contains
only Node and npm; the test asserts that Cargo is unavailable.

| Command | Result |
| --- | --- |
| `cargo build --locked --release` | Passed; Mach-O arm64 executable |
| `cargo test --locked --bin tessbit cli::tests` | 4 original version/invalid-mode module contracts passed |
| `cargo test --locked --lib bits::tests::arbitrary_bytes_across_reads -- --exact` | Original byte-pass module contract passed |
| `cargo test --locked --test filter_tokens pass_writes_each_read_before_reading_again -- --exact` | Original streaming-pass contract passed |
| `cargo test --locked --test cli version_is_stable_without_initialization -- --exact` | Original repeated-version CLI contract passed |
| `cargo test --locked --test cli pass_is_byte_exact -- --exact` | Original binary-pass CLI contract passed |
| `cargo test --locked --test cli unknown_mode_prints_only_diagnostics -- --exact` | Original invalid-mode CLI contract passed |
| `node --test npm/test/launcher.test.cjs` | 6 mock launcher tests passed |
| `node --test npm/test/install.test.mjs` | 22 local archive integration tests passed |
| `cargo fmt --all -- --check` | Passed |
| `cargo check --locked --all-targets --all-features` | Passed |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | Passed |
| `cargo test --locked --all-features` | All 80 tests passed; doc tests also passed |
| `cargo test --locked --bench filters` | All 4 benchmark smoke cases passed |
| `cargo audit --file Cargo.lock` | Passed; 155 dependencies scanned |
| `git diff --cached --check` | Passed |

The release build emitted a local toolchain warning: rust-objcopy could not load
libLLVM.dylib to strip debug information. The release build succeeded, and the
resulting executable passed all native npm checks. No toolchain files changed.

Actual CLI comparisons assert identical stdout bytes, stderr bytes, status and
signal between the installed `tessbit` command and the same release executable.
They cover repeated `--version` with no created state, empty/UTF-8/invalid-UTF-8
and NUL pass inputs from `tests/cli.rs` and `src/bits/mod.rs`, both pass invocation forms, invalid modes
from `tests/cli.rs` and `src/cli.rs`, extra argument boundary cases, and a 9 MiB
binary stream. The packaged executable bytes equal the original build bytes.

An actual omitted-optional install and an actually deleted executable verify
recovery diagnostics. An executable fixture separately checks arbitrary stderr
bytes, shell-sensitive/empty/Unicode argument boundaries, and exit status 37.
The fixture is transport evidence, not Rust behavior evidence. An incompatible
metadata-only archive checks npm's OS/CPU exclusion; it is not an executable for
the other platform. Packing a real binary under the wrong architecture fails.

## Linux x64: Docker execution attempt

Command:

```sh
docker build --platform linux/amd64 --progress plain \
  --build-arg TESSBIT_TEST_EMULATION=rosetta \
  -f npm/tools/linux.Dockerfile -t tessbit-tb23-linux-x64 .
```

The Docker host is Linux aarch64 on the arm64 Mac, so amd64 execution is emulated,
not native x64 hardware. The first attempt lost the Docker daemon during Rust
compilation (`rpc error: ... EOF`, followed by a missing Docker socket), before
Linux executable tests could run. Docker Desktop was started again and the
npm-owned Dockerfile now limits Cargo to two build jobs. The retry built the
Linux release executable and passed all six original focused Rust module/pass
contracts, but the original Rust CLI version test failed its empty-home check.
A separate invocation proved Rosetta itself creates an empty
`HOME/.cache/rosetta`; the Rust CLI printed the correct version and status 0.
The Rust source/tests were not changed.

The final npm-owned verification runs the original Rust module contracts and
uses an explicit `TESSBIT_TEST_EMULATION=rosetta` build argument for the npm
integration suite. It preseeds only this translator directory, then asserts
that the cache stays empty and no other home entries appear. Native tests still
require an entirely empty home. The default Docker build has no accommodation
and is suitable for native x64 hardware. Final emulator results will be recorded
in the PR comments; native x64 hardware remains unverified.

The Dockerfile runs the original focused Rust module contracts in its build stage,
then runs mock selection tests and actual local archive integration tests in a
Node 22 / Debian 12 consumer stage without Cargo. System SQLite is installed in
that consumer image. Network access is used for image/build dependencies; npm
archive installation and CLI checks run offline with isolated temporary state.

## Limits

Native Linux x64 hardware, Linux musl, macOS x64, and Windows were not verified.
Mock tests cover unsupported OS/CPU diagnostics, both platform selection branches,
missing packages, executable errors and signal propagation. These mocks do not
prove native platform execution. Existing repository CI is unchanged; the npm
checks and npm-owned Linux Dockerfile must be run explicitly.
