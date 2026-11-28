#!/usr/bin/env bash
# Latency benchmark for a running food-db instance.
#
# Usage: scripts/bench.sh [base-url] [samples]
#
# Reports p50/p95/max per endpoint for the endpoints that should stay in the
# sub-10 ms range. The first search may import provider records (by design), so
# a brand filter is used to keep the benchmark local-only.
set -euo pipefail

base="${1:-http://localhost:8082}"
samples="${2:-40}"

sample() {
    local label="$1" url="$2"
    local times

    times=$(for _ in $(seq 1 "$samples"); do
        curl -s -o /dev/null -w '%{time_total}\n' "$url"
    done | sort -n)

    awk -v label="$label" '
        { a[NR] = $1 * 1000 }
        END {
            printf "%-30s n=%-3d p50=%6.2fms p95=%6.2fms max=%6.2fms\n",
                label, NR, a[int(NR * 0.5) + 1], a[int(NR * 0.95) + 1], a[NR]
        }' <<<"$times"
}

sample "browse" "$base/ingredients?limit=20"
sample "search (local hit)" "$base/ingredients?search=milk&brand=milka"
sample "barcode lookup" "$base/ingredients?search=7622202323102"
sample "detail" "$base/ingredients/1141"
sample "similar" "$base/ingredients/1141/similar"
