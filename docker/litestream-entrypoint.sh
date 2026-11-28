#!/bin/bash
# Off-site backups of the SQLite catalogue with Litestream.
#
# Litestream 0.5 keeps a single replica per database, so every configured
# destination runs as its own replicator process against the shared /data
# volume. Nothing is written to the bucket until a destination has credentials.
#
# A destination is enabled when its credentials and bucket are set:
#   <NAME>_ACCESS_KEY_ID, <NAME>_SECRET_ACCESS_KEY, <NAME>_BUCKET
# and, for providers without a well-known default, <NAME>_ENDPOINT plus
# <NAME>_REGION. `tigris` and `filebase` default their endpoint; `supabase`
# needs <NAME>_ENDPOINT set to <project-ref>.supabase.co/storage/v1/s3.
# Names come from LITESTREAM_DESTINATIONS (default "tigris filebase supabase"),
# so any other S3-compatible provider can be added by naming it there.
#
# Usage:
#   litestream-entrypoint.sh                  replicate to every destination
#   litestream-entrypoint.sh restore [NAME]   restore the database from NAME
#                                             (default: first configured one)
set -euo pipefail

DB_PATH="${DB_PATH:-/data/nutrition.db}"
BUCKET_PREFIX="${LITESTREAM_PATH:-nutrition.db}"
DESTINATIONS="${LITESTREAM_DESTINATIONS:-tigris filebase supabase}"
WORK_DIR="${LITESTREAM_WORK_DIR:-/tmp/litestream}"

# Configs are built here; they hold no secrets (those go through the
# environment of each replicator process).
umask 077
mkdir -p "$WORK_DIR"

names=()
configs=()
keys=()
secrets=()

env_of() { printenv "$1" 2>/dev/null || true; }

# "endpoint|region" defaults for the providers this project documents.
provider_defaults() {
    case "$1" in
        TIGRIS)   echo "fly.storage.tigris.dev|auto" ;;
        FILEBASE) echo "s3.filebase.io|auto" ;;
        SUPABASE) echo "|us-east-1" ;;
        *)        echo "|auto" ;;
    esac
}

prepare() {
    local name upper access secret bucket endpoint region cfg defaults

    for name in $DESTINATIONS; do
        upper="${name^^}"
        access="$(env_of "${upper}_ACCESS_KEY_ID")"
        secret="$(env_of "${upper}_SECRET_ACCESS_KEY")"
        bucket="$(env_of "${upper}_BUCKET")"

        # Not configured at all: skip silently, this is the common case.
        if [ -z "$access$secret$bucket" ]; then
            continue
        fi
        if [ -z "$access" ] || [ -z "$secret" ] || [ -z "$bucket" ]; then
            echo "litestream: ${name} is partially configured; set ${upper}_ACCESS_KEY_ID, ${upper}_SECRET_ACCESS_KEY and ${upper}_BUCKET" >&2
            exit 1
        fi

        defaults="$(provider_defaults "$upper")"
        endpoint="$(env_of "${upper}_ENDPOINT")"
        region="$(env_of "${upper}_REGION")"
        endpoint="${endpoint:-${defaults%%|*}}"
        region="${region:-${defaults##*|}}"
        if [ -z "$endpoint" ]; then
            echo "litestream: ${upper}_ENDPOINT is required (e.g. abcdefgh.supabase.co/storage/v1/s3)" >&2
            exit 1
        fi

        cfg="$WORK_DIR/$name.yml"
        cat > "$cfg" <<YAML
dbs:
  - path: $DB_PATH
    replica:
      type: s3
      bucket: $bucket
      path: $BUCKET_PREFIX
      endpoint: $endpoint
      region: $region
      force-path-style: true
YAML

        names+=("$name")
        configs+=("$cfg")
        keys+=("$access")
        secrets+=("$secret")
    done
}

replicate_all() {
    local i

    if [ "${#names[@]}" -eq 0 ]; then
        echo "litestream: no backup destination configured (checked: $DESTINATIONS); idling" >&2
        exit 0
    fi

    # A missing database cannot be replicated; wait for the API to create it.
    while [ ! -f "$DB_PATH" ]; do
        echo "litestream: waiting for $DB_PATH to be created" >&2
        sleep 5
    done

    echo "litestream: replicating $DB_PATH to ${names[*]}"
    trap 'kill 0' INT TERM

    for i in "${!names[@]}"; do
        (
            while :; do
                LITESTREAM_ACCESS_KEY_ID="${keys[$i]}" \
                LITESTREAM_SECRET_ACCESS_KEY="${secrets[$i]}" \
                    litestream replicate -config "${configs[$i]}" || true
                echo "litestream: ${names[$i]} replicator exited; restarting in 10s" >&2
                sleep 10
            done
        ) &
    done

    wait
}

restore_one() {
    local want="${1:-${names[0]:-}}" i

    if [ "${#names[@]}" -eq 0 ]; then
        echo "litestream: no backup destination configured; set <NAME>_ACCESS_KEY_ID, <NAME>_SECRET_ACCESS_KEY and <NAME>_BUCKET" >&2
        exit 1
    fi

    for i in "${!names[@]}"; do
        if [ "${names[$i]}" = "$want" ]; then
            echo "litestream: restoring $DB_PATH from $want"
            LITESTREAM_ACCESS_KEY_ID="${keys[$i]}" \
            LITESTREAM_SECRET_ACCESS_KEY="${secrets[$i]}" \
                litestream restore -config "${configs[$i]}" -force -o "$DB_PATH" "$DB_PATH"
            echo "litestream: restored $DB_PATH from $want"
            return 0
        fi
    done

    echo "litestream: destination '$want' is not configured (configured: ${names[*]})" >&2
    exit 1
}

prepare

case "${1:-replicate}" in
    replicate) replicate_all ;;
    restore) restore_one "${2:-}" ;;
    *)
        echo "usage: $0 [replicate|restore [destination]]" >&2
        exit 1
        ;;
esac
