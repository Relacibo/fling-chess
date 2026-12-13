# Game server (REST + WebSocket). The static frontend lives on GitHub Pages,
# the container serves the API and, when mounted, a local `dist/`.

FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY server/Cargo.toml server/Cargo.lock ./server/
COPY server/src ./server/src
RUN cargo build --release --manifest-path server/Cargo.toml

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/server/target/release/arrow-chess-server /usr/local/bin/arrow-chess-server
ENV PORT=8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/arrow-chess-server"]
