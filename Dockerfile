FROM lukemathwalker/cargo-chef:latest-rust-1-slim-bookworm AS chef-bin

FROM rust:1-slim-bookworm AS chef

ARG RUST_TOOLCHAIN=nightly
WORKDIR /src

ENV CARGO_TERM_COLOR=never \
    CARGO_INCREMENTAL=0 \
    RUSTFLAGS="-Zunstable-options --jobs-frontend=8"

COPY --from=chef-bin /usr/local/cargo/bin/cargo-chef /usr/local/cargo/bin/cargo-chef

RUN if [ "${RUST_TOOLCHAIN}" != "stable" ]; then \
      rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal \
      && rustup default "${RUST_TOOLCHAIN}"; \
    fi

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests ./tests
COPY tools ./tools
RUN awk ' \
      /^\[workspace\.package\]/ { sec = "pkg" } \
      /^\[workspace\.dependencies\]/ { sec = "deps" } \
      /^\[/ && !/^\[workspace\.(package|dependencies)\]/ { sec = "" } \
      sec == "pkg" && /^version = "/ { sub(/^version = "[^"]+"/, "version = \"0.0.0\"") } \
      sec == "deps" && /path = "/ { sub(/version = "[^"]+"/, "version = \"0.0.0\"") } \
      { print } \
    ' Cargo.toml > Cargo.toml.tmp && mv Cargo.toml.tmp Cargo.toml \
    && awk ' \
      function flush_blk() { \
        if (!in_pkg) return; \
        if (blk !~ /\nsource = /) sub(/\nversion = "[^"]+"/, "\nversion = \"0.0.0\"", blk); \
        printf "%s", blk; \
        blk = ""; in_pkg = 0; \
      } \
      /^\[\[package\]\]/ { flush_blk(); in_pkg = 1; blk = $0 "\n"; next } \
      in_pkg { blk = blk $0 "\n"; next } \
      { print } \
      END { flush_blk() } \
    ' Cargo.lock > Cargo.lock.tmp && mv Cargo.lock.tmp Cargo.lock \
    && cargo chef prepare --recipe-path recipe.json

FROM chef AS builder

ARG CARGO_PROFILE=dist

COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --profile "${CARGO_PROFILE}" --locked -p zenpie --no-default-features --bin zenpie --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --profile "${CARGO_PROFILE}" --locked -p zenpie --no-default-features --bin zenpie \
    && cp "/src/target/${CARGO_PROFILE}/zenpie" /tmp/zenpie

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /data --shell /usr/sbin/nologin zenpie \
    && mkdir -p /data \
    && chown -R zenpie:zenpie /data

COPY --from=builder /tmp/zenpie /usr/local/bin/zenpie

ENV ZENPIE_NO_UPDATE=1 \
    ZENPIE_HOME=/data \
    ZENPIE_LOG=info

USER zenpie
WORKDIR /data
VOLUME ["/data"]

EXPOSE 3625 3626

ENTRYPOINT ["zenpie", "serve", "--headless", "--inference-addr", "0.0.0.0:3625", "--admin-addr", "0.0.0.0:3626"]
