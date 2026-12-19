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
status or terminating signal is preserved. SIGINT, SIGTERM and SIGHUP received by the
launcher PID are forwarded to Rust; the launcher waits for Rust to exit. No install script downloads a binary,
invokes Cargo, or implements CLI behavior in JavaScript.

Do not copy `node_modules` across platforms. Other OS/CPU combinations are
unsupported. Linux musl and macOS x64 are not release targets.

## Recovering an installation

If the matching **platform package is missing** (for example after installing
with `--omit=optional`), allow optional dependencies and run this in the project:

```sh
npm install --include=optional tessbit@0.1.0
```

The configured registry must supply that version and its matching platform
package, or npm must already have them cached. An empty offline cache can produce
`ENOTCACHED`. For unpublished/local packages, use the two archives below instead.

If the **platform package exists but its executable is missing or damaged**
(`ENOENT`, `EACCES`, or an executable-format error), a normal `npm install` can
say `up to date` and leave the executable broken. From the project containing
`package.json` and a matching `package-lock.json`, reinstall the locked tree:

```sh
npm ci --ignore-scripts --include=optional
./node_modules/.bin/tessbit --version
```

`npm ci` removes and reinstalls **all of `node_modules`**, including unrelated
packages and local edits there. It requires a lockfile that matches the manifest
and the target platform dependencies. Restore or generate that lockfile from the
project's declared dependencies first if it is absent or out of sync.
Every dependency needed for this OS/CPU must be accessible through its registry, npm
cache, or referenced local archive. `--ignore-scripts` is sufficient for Tessbit;
other project dependencies that need install scripts may need their usual setup.

For the local archive installation below, keep both `.tgz` files at their locked
paths and keep the resulting `package.json` and `package-lock.json`. Then the
same repair works without registry access, even with an empty npm cache:

```sh
npm ci --offline --ignore-scripts --include=optional
./node_modules/.bin/tessbit --version
```

Add `--offline` only when **every needed** locked dependency is cached or available as a
local archive. It does not retrieve missing packages and may fail `ENOTCACHED`.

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
cargo test --locked --test bits filter_tokens::pass_writes_each_read_before_reading_again -- --exact
cargo test --locked --test cli version_is_stable_without_initialization -- --exact
cargo test --locked --test cli pass_is_byte_exact -- --exact
cargo test --locked --test cli unknown_mode_prints_only_diagnostics -- --exact
```

Run npm's mock launcher checks separately from actual archive integration:

```sh
node --test npm/test/launcher.test.cjs
node --test npm/test/install.test.mjs npm/test/recovery.test.mjs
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

The suite executes the recovery commands in isolated consumers: an omitted
platform package, a damaged executable that ordinary install leaves unchanged,
and a locked offline reinstall from both local archives. A temporary loopback
registry verifies registry recovery and an empty-cache `ENOTCACHED` failure.
Gateway tests send SIGINT/SIGTERM only to the installed launcher PID, wait for
its Rust child to exit, and rebind the same IPv4/IPv6 port. They clean up the
entire isolated process group on failure. Older Rust revisions without gateway
explicitly skip those tests; for develop integration set `TESSBIT_REQUIRE_GATEWAY=1`
and `TESSBIT_TEST_BINARY` to the integrated release executable. For the Docker
integration build, add `--build-arg TESSBIT_REQUIRE_GATEWAY=1`. An executable fixture separately checks arbitrary stderr bytes,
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
local archive pack/install/CLI checks are offline; recovery checks additionally
use a temporary loopback registry with local tarballs. No public registry is used
by the tests. Existing repository CI
is unchanged; contributors must run these npm checks explicitly.
