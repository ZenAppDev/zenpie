# syntax=docker/dockerfile:1.7
# Multi-arch zero-C OCI image for headless `zenpied` (04-cicd-ota.md §4.1 / ADR-0004).
# Local: docker build -t zenpied:dev .
# Release: built per-arch and pushed by .github/workflows/rust.yml (release-image), see 04-cicd-ota.md §3.6.

FROM rust:1-slim-bookworm AS builder

ARG RUST_TOOLCHAIN=1.100.1
WORKDIR /src

# 零 C 编译依赖门禁：网关编译期严禁调用任何 C/C++ 编译器（ADR-0004）
ENV CC=/usr/bin/false \
    CXX=/usr/bin/false \
    CARGO_TERM_COLOR=never

RUN rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal \
    && rustup default "${RUST_TOOLCHAIN}"

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests ./tests
COPY tools ./tools

# 与二进制发版同一 profile（release + codegen-units=1 + strip debuginfo）；
# 不得用 `|| true` 兜底，否则编译失败会被吞掉，直到 COPY 阶段才报找不到产物
RUN cargo build --profile dist --locked -p zenpied --bin zenpied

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
