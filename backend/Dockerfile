# syntax=docker/dockerfile:1
FROM rust:1.95-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY migrations migrations
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --locked --release -p chainloom \
    && cp /src/target/release/chainloom /chainloom

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 && rm -rf /var/lib/apt/lists/*
COPY --from=builder /chainloom /usr/local/bin/chainloom
USER 65532:65532
ENTRYPOINT ["chainloom"]
CMD ["run","--mode","api","--bind","0.0.0.0:8080"]

FROM node:22-bookworm-slim AS compiler
ARG SOLC_VERSION=0.8.30
WORKDIR /opt/compiler
RUN npm install --ignore-scripts --no-audit --no-fund --omit=dev "solc@${SOLC_VERSION}"
COPY --chmod=0555 compiler.cjs /opt/compiler/solc
FROM runtime AS verifier
COPY --from=compiler /usr/local/bin/node /usr/local/bin/node
COPY --from=compiler /opt/compiler /opt/compiler
ENV SOLC_PATH=/opt/compiler/solc
CMD ["run","--mode","verifier","--bind","0.0.0.0:8080"]

FROM runtime AS backend
