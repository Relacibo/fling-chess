# Static frontend: the Vite build in dist/, served by its own nginx container
# (`fling-chess-web`) behind Traefik, same origin as the API.
#
# Lives in web/ (next to nginx.conf) although the build needs the repository
# root as context: the Dockerfile itself never belongs to the frontend source,
# and the root Dockerfile stays the Rust image for server and matchmaker.
#
# Build (frontend only, no API base: same origin is the default):
#   podman build -f web/Dockerfile -t fling-chess-web .

FROM node:22-slim AS build
WORKDIR /src

# Dependencies first: this layer survives every source change.
COPY package.json package-lock.json ./
RUN npm ci

COPY tsconfig.json vite.config.ts index.html prototype.html account.html ./
COPY public ./public
COPY src ./src
COPY scripts ./scripts
COPY measure ./measure
COPY sandbox ./sandbox

# Root base, no VITE_API_BASE/VITE_WS_BASE: the app talks to /api, /queue and
# /ws on its own host.
RUN BASE_URL=/ npm run build

FROM nginx:1-alpine
COPY web/nginx.conf /etc/nginx/conf.d/default.conf
COPY --from=build /src/dist /usr/share/nginx/html

EXPOSE 8080
