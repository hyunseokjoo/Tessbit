# Run with --platform linux/amd64. On an arm64 host Docker emulates x64;
# this executes a real Linux ELF binary, but is not a native x64 hardware run.
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends libsqlite3-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /work
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src ./src
COPY tests ./tests
COPY benches ./benches
ENV CARGO_BUILD_JOBS=2
RUN cargo build --locked --release

FROM build AS rust-contracts
RUN cargo test --locked --no-run --bin tessbit --lib --test filter_tokens
RUN cargo test --locked --bin tessbit cli::tests \
    && cargo test --locked --lib bits::tests::arbitrary_bytes_across_reads -- --exact \
    && cargo test --locked --test filter_tokens pass_writes_each_read_before_reading_again -- --exact

# The installation/launch checks run in a consumer image without Cargo.
FROM node:22-bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends libsqlite3-0 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /work
COPY Cargo.toml ./
COPY npm ./npm
COPY --from=rust-contracts /work/target/release/tessbit ./target/release/tessbit
ARG TESSBIT_TEST_EMULATION=
ARG TESSBIT_REQUIRE_GATEWAY=0
ENV TESSBIT_REQUIRE_GATEWAY=$TESSBIT_REQUIRE_GATEWAY
ENV TESSBIT_TEST_EMULATION=$TESSBIT_TEST_EMULATION
RUN node --test npm/test/launcher.test.cjs
RUN node --test npm/test/install.test.mjs npm/test/recovery.test.mjs
