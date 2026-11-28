# syntax=docker/dockerfile:1

# ---- build ------------------------------------------------------------------
FROM rust:1-slim-bookworm AS builder

WORKDIR /build

# Build the dependency graph in its own layer so source edits do not rebuild it.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
    && printf 'fn main() {}\n' > src/main.rs \
    && : > src/lib.rs \
    && cargo build --release --locked

COPY src ./src
# COPY preserves the sources' mtimes, which can predate the placeholder build
# above; touch them so cargo does not reuse the placeholder binary.
RUN find src -type f -exec touch {} + \
    && cargo build --release --locked

# ---- runtime ----------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

# Set by BuildKit for multi-platform builds; selects the Python driver variant.
ARG TARGETARCH

# ca-certificates: outbound HTTPS to Open Food Facts / USDA.
# sqlite3: first-boot schema creation in the entrypoint.
# curl: container healthcheck.
# python3: runs the bundled migration tool (`food-db-migrate`).
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl sqlite3 python3 python3-venv \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /app app \
    && mkdir -p /data \
    && chown app:app /data

COPY --from=builder /build/target/release/food-db /usr/local/bin/food-db

# Bundled Postgres -> SQLite migration, available as `food-db-migrate` so a
# deploy can refresh the catalogue in place (Docker, Fly, any container host).
COPY migration-tool /app/migration-tool

# psycopg's binary wheels are not published for 32-bit ARM (linux/arm/v7), so
# that platform uses the pure-Python psycopg, which loads Debian's libpq at
# runtime instead of bundling one.
RUN if [ "$TARGETARCH" = "arm" ]; then \
        apt-get update \
        && apt-get install -y --no-install-recommends libpq5 \
        && rm -rf /var/lib/apt/lists/*; \
    fi

RUN python3 -m venv /opt/migrate \
    && if [ "$TARGETARCH" = "arm" ]; then \
        /opt/migrate/bin/pip install --no-cache-dir psycopg python-dotenv; \
    else \
        /opt/migrate/bin/pip install --no-cache-dir -r /app/migration-tool/requirements.txt; \
    fi \
    && chown -R app:app /app/migration-tool

# Both scripts on PATH: `entrypoint.sh` for the server, `food-db-migrate` for
# one-off catalogue refreshes.
COPY --chmod=755 docker/ /usr/local/bin/

ENV RUST_LOG=warn,food_db=info,tower_http=info

# The API opens `sqlite://nutrition.db` relative to the working directory, so
# the working directory is the data volume.
WORKDIR /data
USER app

EXPOSE 8082

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8082/health > /dev/null || exit 1

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["food-db"]
