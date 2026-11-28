#!/bin/sh
# Prepares the SQLite catalogue on the data volume before starting the API.
#
# The schema file is idempotent (every statement is `IF NOT EXISTS`), but it is
# only applied when the `ingredients` table is missing, so restarts never touch
# a populated catalogue.
set -eu

DB_PATH="${DB_PATH:-/data/nutrition.db}"
SCHEMA_PATH="${SCHEMA_PATH:-/app/migration-tool/schema.sql}"

if ! sqlite3 "$DB_PATH" "SELECT 1 FROM ingredients LIMIT 1" >/dev/null 2>&1; then
    echo "initializing database schema at $DB_PATH"
    sqlite3 "$DB_PATH" < "$SCHEMA_PATH"
fi

exec "$@"
