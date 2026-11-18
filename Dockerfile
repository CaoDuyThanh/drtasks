# drtasks server image, entirely self-contained: the server binary, the web UI and the role prompts are
# built or copied in here. The only thing outside the image is the database volume (/data).
# Stages: web UI (node) and server (rust) build in parallel, then a slim runtime image as a non-root user.

FROM node:20-bookworm-slim AS ui
WORKDIR /ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui/ ./
RUN npm run build

FROM rust:1-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY types types
COPY server server
COPY cli cli
RUN cargo build --release --locked -p drtasks-server

FROM debian:bookworm-slim
# curl is only used by the container healthcheck.
RUN apt-get update \
 && apt-get install -y --no-install-recommends curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin drtasks \
 && mkdir -p /data /prompts \
 && chown drtasks:drtasks /data
COPY --from=builder /src/target/release/drtasks-server /usr/local/bin/drtasks-server
COPY prompts /prompts
COPY --from=ui /ui/dist /ui

ENV DRTASKS_DB=/data/drtasks.db \
    DRTASKS_PROMPTS=/prompts \
    DRTASKS_UI_DIR=/ui \
    DRTASKS_BIND=0.0.0.0:8787

USER drtasks
EXPOSE 8787
CMD ["drtasks-server"]
