
FROM rust:1-slim-bookworm AS builder

ARG RUST_TOOLCHAIN=stable
ARG CARGO_PROFILE=dist
ARG TARGETARCH
WORKDIR /src

ENV CARGO_TERM_COLOR=never

RUN rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal \
    && rustup default "${RUST_TOOLCHAIN}"

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests ./tests
COPY tools ./tools

RUN --mount=type=cache,id=zenpie-cargo-reg-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=zenpie-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=zenpie-cargo-target-${TARGETARCH}-${CARGO_PROFILE}-thin,target=/src/target,sharing=locked \
    cargo build --profile "${CARGO_PROFILE}" --locked -p zenpie --no-default-features --bin zenpie \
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
