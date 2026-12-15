# syntax=docker/dockerfile:1.7
# Multi-arch OCI image for headless `zenpie` (docs/architecture/04-cicd-ota.md, section 「各平台发什么」 / ADR-0021（原 ADR-0012） / ADR-0020).
# Local: docker build -t zenpie:dev .
# Release: built per-arch and pushed by .github/workflows/ci.yml (release-image), see docs/architecture/04-cicd-ota.md, section 「各平台发什么」.

FROM rust:1-slim-bookworm AS builder

ARG RUST_TOOLCHAIN=nightly
ARG CARGO_PROFILE=dist
ARG TARGETARCH
WORKDIR /src

# ADR-0021（原 ADR-0012）：zenpie-gateway / zenpie-host / zenpie-core 保持零 C 编译；无头 zenpie 仅在入口经审计白名单编译 mimalloc（libmimalloc-sys），
# 使用 rust:1-slim-bookworm 内置的 gcc 编译 static.c；正式版与 RC 预发布统一采用 [profile.dist]（opt-level=3 + fat LTO + codegen-units=1）。
ENV CARGO_TERM_COLOR=never

RUN rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal \
    && rustup default "${RUST_TOOLCHAIN}"

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests ./tests
COPY tools ./tools

# 先断言核心/宿主/网关库零 C 编译，再经审计白名单构建无头 zenpie（--no-default-features），不得用 `|| true` 吞错；
# 使用 BuildKit cache mount 持久化 Cargo 索引、git 依赖与目标构建产物，避免改动源码时全量重编依赖。
RUN --mount=type=cache,id=zenpie-cargo-reg-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=zenpie-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=zenpie-cargo-target-${TARGETARCH}-${CARGO_PROFILE},target=/src/target,sharing=locked \
    CC=/usr/bin/false CXX=/usr/bin/false cargo build --profile "${CARGO_PROFILE}" --locked -p zenpie-gateway -p zenpie-host -p zenpie-core \
    && cargo build --profile "${CARGO_PROFILE}" --locked -p zenpie --no-default-features --bin zenpie \
    && cp "/src/target/${CARGO_PROFILE}/zenpie" /tmp/zenpie

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /data --shell /usr/sbin/nologin zenpie \
    && mkdir -p /data \
    && chown -R zenpie:zenpie /data

COPY --from=builder /tmp/zenpie /usr/local/bin/zenpie

# 容器镜像由编排器更新，禁用进程内 OTA 自更新（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」与「各平台发什么」两节）
ENV ZENPIE_NO_UPDATE=1 \
    ZENPIE_HOME=/data \
    ZENPIE_LOG=info

USER zenpie
WORKDIR /data
VOLUME ["/data"]

EXPOSE 3625 3626

ENTRYPOINT ["zenpie", "serve", "--headless", "--inference-addr", "0.0.0.0:3625", "--admin-addr", "0.0.0.0:3626"]
