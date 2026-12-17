# Game server + matchmaker. One image, two roles:
#   default        fling-chess-server  (REST + WebSocket, authoritative flights)
#   command        fling-matchmaker    (rooms and the random queue)
# The static frontend is built and served by its own image (web/Dockerfile,
# nginx container `fling-chess-web`), on the same host as these services.

FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY protocol ./protocol
COPY server ./server
COPY matchmaker ./matchmaker
RUN cargo build --release -p fling-chess-server -p fling-matchmaker

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/fling-chess-server /usr/local/bin/fling-chess-server
COPY --from=build /src/target/release/fling-matchmaker /usr/local/bin/fling-matchmaker
ENV PORT=8080
# Admins, measurement invites and measurements live in PostgreSQL; the
# migrations in server/migrations are embedded and run at start. Without
# DATABASE_URL the server still plays, but /admin and the uploads answer 503
# (no volume, nothing to keep in the container).
# Secrets come from the deployment environment, the same values in both roles:
#   SESSION_SECRET  sessions (fc_session + websocket token), OAuth state,
#                   internal header between matchmaker and game server
#   INVITE_SECRET   measurement invites and room invitations
# Only the game server additionally uses:
#   DATABASE_URL, GITHUB_CLIENT_ID, GITHUB_CLIENT_SECRET, LICHESS_CLIENT_ID,
#   PUBLIC_BASE_URL, ADMIN_GITHUB_IDS
# Both secrets are required outside local development: the binary refuses to
# start without them (PUBLIC_BASE_URL decides what "local" means).
EXPOSE 8080
ENTRYPOINT ["fling-chess-server"]
