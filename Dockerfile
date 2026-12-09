# syntax=docker/dockerfile:1.7
# Multi-arch OCI image for headless `zenpied` (04-cicd-ota.md §4.1 / ADR-0012).
# Local: docker build -t zenpied:dev .
# Release: built per-arch and pushed by .github/workflows/rust.yml (release-image), see 04-cicd-ota.md §3.6.

FROM rust:1-slim-bookworm AS builder

ARG RUST_TOOLCHAIN=1.100.1
WORKDIR /src

# ADR-0012：zenpie-host / zenpie-core 保持零 C 编译；zenpied 仅在入口经审计白名单编译 mimalloc（libmimalloc-sys），
# 使用 rust:1-slim-bookworm 内置的 gcc 编译 static.c；[profile.release] 已开启 fat LTO 与 strip = "symbols"。
ENV CARGO_TERM_COLOR=never

RUN rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal \
    && rustup default "${RUST_TOOLCHAIN}"

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests ./tests
COPY tools ./tools

# 与二进制发版同一 profile（release + fat LTO + codegen-units=1 + strip symbols）；
# 先断言核心/宿主库零 C 编译，再经审计白名单构建启用 mimalloc 的 zenpied（ADR-0012），不得用 `|| true` 吞错
RUN CC=/usr/bin/false CXX=/usr/bin/false cargo build --profile dist --locked -p zenpie-host -p zenpie-core \
    && cargo build --profile dist --locked -p zenpied --bin zenpied

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /data --shell /usr/sbin/nologin zenpie \
    && mkdir -p /data \
    && chown -R zenpie:zenpie /data

COPY --from=builder /src/target/dist/zenpied /usr/local/bin/zenpied

# 容器镜像由编排器更新，禁用进程内 OTA 自更新（04-cicd-ota.md §5.6）
ENV ZENPIE_NO_UPDATE=1 \
    ZENPIE_HOME=/data \
    ZENPIE_LOG=info

USER zenpie
WORKDIR /data
VOLUME ["/data"]

EXPOSE 3625 3626

ENTRYPOINT ["zenpied", "serve", "--headless", "--inference-addr", "0.0.0.0:3625", "--admin-addr", "0.0.0.0:3626"]
