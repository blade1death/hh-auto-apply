# syntax=docker/dockerfile:1

FROM lukemathwalker/cargo-chef:latest-rust-1.86-slim-bookworm AS chef
WORKDIR /app

FROM chef AS planner
COPY Cargo.toml Cargo.lock* ./
COPY migrations ./migrations
COPY src ./src
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

COPY Cargo.toml Cargo.lock* ./
COPY migrations ./migrations
COPY src ./src
RUN cargo test --release -- --nocapture && \
    cargo build --release --bin career-hub-backend

FROM debian:bookworm-slim AS runtime
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    useradd --system --create-home --shell /usr/sbin/nologin appuser

WORKDIR /app
COPY --from=builder /app/target/release/career-hub-backend /usr/local/bin/career-hub-backend

USER appuser
EXPOSE 8080
ENV APP_HOST=0.0.0.0
ENV APP_PORT=8080
ENV RUST_LOG=career_hub_backend=info,tower_http=info

ENTRYPOINT ["/usr/local/bin/career-hub-backend"]
