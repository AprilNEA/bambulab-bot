FROM rust:1.86-bookworm AS builder

RUN apt-get update && apt-get install -y cmake pkg-config libssl-dev protobuf-compiler && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY build.rs ./
COPY proto ./proto
COPY src ./src

RUN cargo build --release

FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y ca-certificates libssl3 && rm -rf /var/lib/apt/lists/*

COPY --from=builder /app/target/release/bambulab-bot /usr/local/bin/bambulab-bot

ENTRYPOINT ["bambulab-bot"]
