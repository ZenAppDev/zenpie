# syntax=docker/dockerfile:1.7
# Multi-arch OCI image for headless `zenpie` (04-cicd-ota.md §4.1 / ADR-0012 / ADR-0020).
# Local: docker build -t zenpie:dev .
# Release: built per-arch and pushed by .github/workflows/ci.yml (release-image), see 04-cicd-ota.md §3.6.

FROM rust:1-slim-bookworm AS builder

ARG RUST_TOOLCHAIN=nightly
WORKDIR /src

# ADR-0012：zenpie-gateway / zenpie-host / zenpie-core 保持零 C 编译；无头 zenpie 仅在入口经审计白名单编译 mimalloc（libmimalloc-sys），
# 使用 rust:1-slim-bookworm 内置的 gcc 编译 static.c；[profile.dist] 已开启 fat LTO 与 strip = "symbols"。
ENV CARGO_TERM_COLOR=never

RUN rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal \
    && rustup default "${RUST_TOOLCHAIN}"

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests ./tests
COPY tools ./tools

# 与二进制发版同一 profile（dist + fat LTO + codegen-units=1 + strip symbols）；
# 先断言核心/宿主/网关库零 C 编译，再经审计白名单构建无头 zenpie（--no-default-features，ADR-0012），不得用 `|| true` 吞错
RUN CC=/usr/bin/false CXX=/usr/bin/false cargo build --profile dist --locked -p zenpie-gateway -p zenpie-host -p zenpie-core \
    && cargo build --profile dist --locked -p zenpie --no-default-features --bin zenpie

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /data --shell /usr/sbin/nologin zenpie \
    && mkdir -p /data \
    && chown -R zenpie:zenpie /data

COPY --from=builder /src/target/dist/zenpie /usr/local/bin/zenpie

# 容器镜像由编排器更新，禁用进程内 OTA 自更新（04-cicd-ota.md §5.6）
ENV ZENPIE_NO_UPDATE=1 \
    ZENPIE_HOME=/data \
    ZENPIE_LOG=info

USER zenpie
WORKDIR /data
VOLUME ["/data"]

EXPOSE 3625 3626

ENTRYPOINT ["zenpie", "serve", "--headless", "--inference-addr", "0.0.0.0:3625", "--admin-addr", "0.0.0.0:3626"]
