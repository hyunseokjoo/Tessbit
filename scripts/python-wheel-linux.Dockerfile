# syntax=docker/dockerfile:1
# Local wheel validation only; invoke with --platform linux/amd64.
FROM rust:1-bookworm

RUN apt-get update && apt-get install -y --no-install-recommends \
    python3-venv patchelf && rm -rf /var/lib/apt/lists/*
RUN python3 -m venv /opt/wheel-tools && \
    /opt/wheel-tools/bin/pip install --no-cache-dir 'maturin>=1.10,<2' packaging
ENV PATH="/opt/wheel-tools/bin:${PATH}"
WORKDIR /wheel-check
COPY Cargo.toml Cargo.lock rust-toolchain.toml pyproject.toml ./
RUN cargo --version && rustc --version
COPY src/ src/
COPY tests/ tests/
COPY benches/ benches/
COPY examples/ examples/
COPY scripts/check-python-wheel.py scripts/check-python-wheel.py

# Native macOS runs the full Rust suite, including the CLI subprocess tests.
# Rosetta seeds ~/.cache in env-cleared CLI test homes; the shared checker
# compares Linux CLI state against the isolated post-install baseline.
RUN --mount=type=cache,id=tessbit-tb24-linux-target,target=/wheel-check/target \
    --mount=type=cache,id=tessbit-tb24-linux-cargo,target=/usr/local/cargo/registry \
    cargo clean --package tessbit && \
    cargo clean --release --package tessbit && \
    cargo test --locked --features sqlx-sqlite/bundled --bin tessbit cli::tests::version_preserves_prerelease -- --exact && \
    cargo test --locked --features sqlx-sqlite/bundled --lib bits::tests::arbitrary_bytes_across_reads -- --exact && \
    cargo test --locked --features sqlx-sqlite/bundled --bin tessbit cli::tests::reject_unknown_mode -- --exact && \
    rm -rf target/python-wheels/linux && \
    maturin build --release --locked --out target/python-wheels/linux && \
    python scripts/check-python-wheel.py target/python-wheels/linux/*.whl \
    target/release/tessbit > /wheel-verification.json && cat /wheel-verification.json && \
    mkdir /wheel-artifacts && cp target/python-wheels/linux/*.whl \
    target/release/tessbit /wheel-artifacts/

# Every run checks a fresh venv again; --network none proves offline installation.
CMD ["sh", "-ec", "python scripts/check-python-wheel.py /wheel-artifacts/*.whl /wheel-artifacts/tessbit"]
