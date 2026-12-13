# Game server + matchmaker. One image, two roles:
#   default        arrow-chess-server  (REST + WebSocket, authoritative flights)
#   command        fling-matchmaker    (rooms and the random queue)
# The static frontend lives on GitHub Pages.

FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY protocol ./protocol
COPY server ./server
COPY matchmaker ./matchmaker
RUN cargo build --release -p arrow-chess-server -p fling-matchmaker

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/arrow-chess-server /usr/local/bin/arrow-chess-server
COPY --from=build /src/target/release/fling-matchmaker /usr/local/bin/fling-matchmaker
ENV PORT=8080
EXPOSE 8080
ENTRYPOINT ["arrow-chess-server"]
