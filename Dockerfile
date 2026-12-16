# syntax=docker/dockerfile:1.7

# ---------- 构建阶段：只构建服务端与远程 runtime daemon，不构建 gpui 桌面端 ----------
FROM rust:1.88-bookworm AS builder

WORKDIR /src

RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release -p teamai-cli -p teamai-daemon

# ---------- 运行阶段 ----------
FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        git \
        openssh-client \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --uid 10001 --shell /usr/sbin/nologin teamai \
    && mkdir -p /data \
    && chown -R teamai:teamai /data

COPY --from=builder /src/target/release/teamai /usr/local/bin/teamai
COPY --from=builder /src/target/release/teamai-daemon /usr/local/bin/teamai-daemon
COPY README.md LICENSE /opt/teamai/

ENV HOME=/home/teamai
ENV RUST_LOG=info

WORKDIR /opt/teamai
USER teamai

EXPOSE 8787
VOLUME ["/data"]

ENTRYPOINT ["/usr/local/bin/teamai"]
# 令牌通过 TEAMAI_TOKEN 环境变量提供；serve 要求至少 8 个字符。
CMD ["--db", "/data/teamai.db", "serve", "--addr", "0.0.0.0:8787"]
