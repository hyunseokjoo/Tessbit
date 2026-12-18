# Local native Python wheels

`pyproject.toml` uses Maturin's `bin` bindings and reads its dynamic version from
`Cargo.toml`. The wheel installs the existing native `tessbit` executable into
the environment's `bin` directory. It contains no Python execution code,
bindings, or runtime dependencies. Building needs Rust; installing the wheel
and running the CLI need neither Rust nor Node.

Wheel builds enable the existing `sqlx-sqlite/bundled` dependency feature to
statically link the SQLite source already locked by Cargo. Maturin's audit is
set to `check`: repairing an
external shared-library dependency can create a Python launcher in a bin
wheel, so such a build must fail rather than silently add Python execution
logic. This requires no Cargo manifest/lock or Rust source changes, and avoids
depending on the build machine's SQLite version or static-library paths.

The initial validation targets are macOS arm64 and Linux x64. These commands
create local artifacts only; they do not upload to PyPI or any other registry.
The checker needs Python 3.11+ and `packaging` as contributor tooling. The wheel
metadata allows Python 3.8+ because the CLI itself does not execute Python.

## macOS arm64

From the repository root, create a temporary tooling environment:

```sh
python3 -m venv /tmp/tessbit-wheel-tools
/tmp/tessbit-wheel-tools/bin/python -m pip install 'maturin>=1.10,<2' packaging
```

Run the existing Rust contracts separately (no Rust test sources are changed):

```sh
cargo test --locked --bin tessbit cli::tests::version_preserves_prerelease -- --exact
cargo test --locked --lib bits::tests::arbitrary_bytes_across_reads -- --exact
cargo test --locked --bin tessbit cli::tests::reject_unknown_mode -- --exact
cargo test --locked --test cli pass_is_byte_exact -- --exact
cargo test --locked --test cli unknown_mode_prints_only_diagnostics -- --exact
```

Build a local wheel, then compare it with the executable from that same build:

```sh
/tmp/tessbit-wheel-tools/bin/maturin build --release --locked --out target/python-wheels/macos
/tmp/tessbit-wheel-tools/bin/python scripts/check-python-wheel.py \
  target/python-wheels/macos/*.whl target/release/tessbit
```

## Linux x64

Docker builds and executes Linux x64 code, including when the host is arm64:

```sh
docker build --platform linux/amd64 --progress plain \
  -f scripts/python-wheel-linux.Dockerfile -t tessbit-wheel-check:tb24 .
docker run --rm --network none --platform linux/amd64 tessbit-wheel-check:tb24
```

The image runs the three Rust module contracts above with the wheel's bundled
SQLite feature, builds an actual local Linux
wheel, and invokes the same Python checker. On an arm64 host this uses x64
emulation; it does not measure native x64 performance. The default Maturin
audit determines the Linux compatibility tag; the result is not a promise of
compatibility with every Linux distribution. This verification image and its
wheel remain local.

Each `docker run` repeats the fresh-venv installation check with networking
disabled, using the wheel and exact build executable retained in the image.

The existing Rust CLI integration tests and the complete Rust suite run on
native macOS. Under this host's Linux x64 Rosetta emulation, even a subprocess
with a cleared environment creates `HOME/.cache/rosetta`, which conflicts with
those existing tests' empty-home assertions. The shared wheel checker records
the isolated home/cwd immediately after installation, before invoking Tessbit,
and requires every CLI case to preserve that state. Rosetta's pre-existing
empty cache directories are recorded in JSON. All the same CLI fixture
arguments/bytes execute on both platforms. No Rust tests are changed.

## Observable contracts

For each case the checker accepts an argument vector and stdin bytes, executes
both the direct build and the installed command, and compares the exit status,
stdout bytes, and stderr bytes. It also checks expected success/error behavior.
The version case runs twice without initialization. The pass cases use the
same empty, Korean/CRLF, and `00 ff 0a` inputs as `tests/cli.rs`, through both
`filter` and `filter --mode pass`. Both commands also receive the Rust module's
`ff 00 0d 0a` pass input. The error cases use the integration test's
`filter --mode unknown` and parser module's `filter --mode raw`, both with
empty stdin, expecting exit 2 and diagnostics only. `src/cli.rs` separately
checks `1.2.3-rc.1` version formatting.

The checker verifies the wheel's only payload is the native executable and
that the wheel payload, build output, and installed executable are identical.
It compares wheel metadata and installed distribution versions with the Rust
package version using PEP 440 normalization (including prerelease versions).
It creates a fresh temporary venv and installs with `--no-index --no-deps
--no-cache-dir --only-binary=:all:` under an empty PATH. The execution PATH
contains only the temporary venv's `bin`; Rust and Node tools are explicitly
checked to be absent. The command is resolved by name from that PATH.

HOME, user configuration/data directories, cwd, and temporary files are isolated
from real accounts. No initialization or account access occurs; each CLI case
must preserve its home/config/data/state and working directories relative to
the post-install baseline. Temporary runtime caches stay inside the isolated
root; JSON records Rosetta's seeded directories. JSON evidence also records the
platform, versions, SHA-256 digests, arguments, input/output hex, and exit codes.

Repository checks remain unchanged and must also pass:

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
cargo test --locked --bench filters
cargo audit --file Cargo.lock
```
