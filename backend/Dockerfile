FROM rust:1.94-slim-bookworm AS builder
WORKDIR /app

RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    libpq-dev \
    gcc \
    libc6-dev \
    curl \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/

ARG MIGRATIONS_HASH=unknown
RUN echo "migrations_hash=${MIGRATIONS_HASH}" && \
    cargo build --release --bin shipyard

# Download the static Docker CLI binary (just the `docker` command — no daemon,
# no containerd, no runc) along with the Compose and Buildx CLI plugins. Doing
# this in the builder means the runtime image needs no curl/wget at all.
ARG DOCKER_CLI_VERSION=27.5.0
ARG COMPOSE_VERSION=v2.27.1
ARG BUILDX_VERSION=v0.20.1
RUN set -eux; \
    ARCH=$(uname -m); \
    case "${ARCH}" in \
        x86_64)  BUILDX_ARCH="amd64" ;; \
        aarch64) BUILDX_ARCH="arm64" ;; \
        *) echo "Unsupported architecture: ${ARCH}" >&2; exit 1 ;; \
    esac; \
    curl -fsSL "https://download.docker.com/linux/static/stable/${ARCH}/docker-${DOCKER_CLI_VERSION}.tgz" \
        | tar -xz --strip-components=1 -C /usr/local/bin docker/docker; \
    curl -fsSL "https://github.com/docker/compose/releases/download/${COMPOSE_VERSION}/docker-compose-linux-${ARCH}" \
        -o /docker-compose && chmod +x /docker-compose; \
    curl -fsSL "https://github.com/docker/buildx/releases/download/${BUILDX_VERSION}/buildx-${BUILDX_VERSION}.linux-${BUILDX_ARCH}" \
        -o /docker-buildx && chmod +x /docker-buildx && \
    curl -fsSL https://www.postgresql.org/media/keys/ACCC4CF8.asc -o /pgdg.asc

# ─── Runtime ─────────────────────────────────────────────────────────────────
FROM debian:bookworm-slim AS runtime

# Runtime deps + PostgreSQL 17 PGDG client tools (pg_dump/pg_restore v17 supports PG 12–17 servers).
COPY --from=builder /pgdg.asc /usr/share/keyrings/postgresql-pgdg.asc
RUN apt-get update && apt-get install -y \
    ca-certificates \
    libpq5 \
    libssl3 \
    git \
    openssh-client \
    && echo "deb [signed-by=/usr/share/keyrings/postgresql-pgdg.asc] http://apt.postgresql.org/pub/repos/apt bookworm-pgdg main" > /etc/apt/sources.list.d/pgdg.list \
    && apt-get update \
    && apt-get install -y postgresql-client-17 \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /usr/local/lib/docker/cli-plugins

# Static Docker CLI (musl-compiled upstream binary, no glibc dep, ~60 MB).
COPY --from=builder /usr/local/bin/docker                  /usr/local/bin/docker
# Docker Compose v2 and Buildx CLI plugins.
COPY --from=builder /docker-compose                        /usr/local/lib/docker/cli-plugins/docker-compose
COPY --from=builder /docker-buildx                         /usr/local/lib/docker/cli-plugins/docker-buildx
# Shipyard binary (debug symbols stripped by [profile.release] strip = true).
COPY --from=builder /app/target/release/shipyard           /usr/local/bin/shipyard

ARG GIT_SHA=dev
ARG BUILD_DATE=unknown
ARG DOCKER_REPO=

ENV PATH="/usr/lib/postgresql/17/bin:${PATH}" \
    SHIPYARD_GIT_SHA=$GIT_SHA \
    SHIPYARD_BUILD_DATE=$BUILD_DATE \
    SHIPYARD_DOCKER_REPO=$DOCKER_REPO

EXPOSE 3001

CMD ["/usr/local/bin/shipyard"]
