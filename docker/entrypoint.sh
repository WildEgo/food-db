#!/bin/sh
# Entrypoint for food-db container.
#
# The application automatically initializes the PostgreSQL schema on startup.
set -eu

exec "$@"
