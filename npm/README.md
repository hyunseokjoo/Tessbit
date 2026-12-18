# Tessbit npm CLI

The `tessbit` package supplies a thin Node launcher. Its exact-version optional
dependencies contain the existing Rust executable: `tessbit-darwin-arm64` for
macOS arm64 and `tessbit-linux-x64` for Linux x64 with glibc. Node 18 or later is
required. Linux uses system SQLite 3.37 or later (`libsqlite3-0` on Debian 12);
macOS uses system SQLite. Cargo is needed to build artifacts, not to install or
run them. This change does not publish any package.

Once these packages are made available, `npm install --include=optional tessbit`
installs the matching executable and exposes `node_modules/.bin/tessbit`.
Arguments and inherited stdin/stdout/stderr go directly to Rust. Rust's exit
status or terminating signal is preserved. No install script downloads a binary,
invokes Cargo, or implements CLI behavior in JavaScript.

Do not copy `node_modules` across platforms. For a missing platform package or
executable, reinstall with `npm install --include=optional tessbit@0.1.0` on a
supported machine. Other OS/CPU combinations are unsupported. Linux musl and
macOS x64 are not release targets.

## Local archives

Build the existing Cargo binary on the target platform, then package it:

```sh
cargo build --locked --release
node npm/tools/pack.mjs darwin-arm64 target/release/tessbit /tmp/tessbit-archives
# On Linux x64, use linux-x64 in place of darwin-arm64.
```

The tool checks executable format/architecture and Cargo/npm version alignment,
copies the executable unchanged into an isolated staging directory, sets its
execute permission, and runs offline `npm pack` for both packages. It never
publishes. Binary artifacts and tarballs are not committed. Use the supplied
tool to assemble platform archives; the source manifest alone has no executable.

An offline local consumer can install both matching archives together:

```sh
npm install --offline --ignore-scripts \
  /tmp/tessbit-archives/tessbit-0.1.0.tgz \
  /tmp/tessbit-archives/tessbit-darwin-arm64-0.1.0.tgz
./node_modules/.bin/tessbit --version
```

## Verification

Run the existing Rust contracts separately, using their original test bodies:

```sh
cargo test --locked --bin tessbit cli::tests
cargo test --locked --lib bits::tests::arbitrary_bytes_across_reads -- --exact
cargo test --locked --test filter_tokens pass_writes_each_read_before_reading_again -- --exact
cargo test --locked --test cli version_is_stable_without_initialization -- --exact
cargo test --locked --test cli pass_is_byte_exact -- --exact
cargo test --locked --test cli unknown_mode_prints_only_diagnostics -- --exact
```

Run npm's mock launcher checks separately from actual archive integration:

```sh
node --test npm/test/launcher.test.cjs
node --test npm/test/install.test.mjs
```

The integration suite needs a same-host release binary at `target/release/tessbit`.
Set `TESSBIT_TEST_BINARY` to test another same-host build. It packs local archives
and installs them offline with the registry set to a closed loopback port. Homes,
XDG configuration/data/state/cache, npm configuration, npm cache, install trees,
input data and staging files live under temporary directories and are removed.
The executable PATH contains Node and npm only, and an assertion proves Cargo is
unavailable. Tests compare the installed command with that exact binary, including
stdout/stderr bytes and status, using the version/pass/invalid-mode inputs from
`tests/cli.rs`, `src/bits/mod.rs` and `src/cli.rs`. Repeated version queries leave no state. A 9 MiB
binary stream also checks that the launcher imposes no capture buffer limit.

The suite tests an actually missing binary and an install omitting optional
dependencies. An executable fixture separately checks arbitrary stderr bytes,
argument boundaries and a nonstandard exit code. A metadata fixture verifies npm skips the incompatible
OS/CPU dependency. Mock checks cover both selection branches, unsupported hosts,
execution errors, argument boundaries and signals; those are not cross-platform
execution evidence.

Linux verification is isolated from existing CI in an npm-owned Dockerfile:

```sh
docker build --platform linux/amd64 -f npm/tools/linux.Dockerfile \
  -t tessbit-tb23-linux-x64 .
```

On an arm64 Mac using Docker's Rosetta translator, add
`--build-arg TESSBIT_TEST_EMULATION=rosetta`. Rosetta itself creates an empty
`HOME/.cache/rosetta` before Rust starts. This explicit test-only option preseeds
that directory and checks it remains empty, with no other home entries. Native
runs keep the strict empty-home check. The unmodified Rust CLI version test was
also attempted under Rosetta and failed its empty-home assertion for this
translator-created directory; the original Rust CLI tests pass natively.

It builds the same Rust source, runs the existing focused Rust module contracts, then
packs, installs and executes the Linux x64 ELF in a Node 22 consumer image with
no Cargo. On arm64 Docker hosts this is actual execution under x64 emulation;
report it separately from native x64 hardware validation. Building the image
requires network access for base images, OS packages and Cargo dependencies;
the npm pack/install/CLI tests themselves are offline. Existing repository CI
is unchanged; contributors must run these npm checks explicitly.
