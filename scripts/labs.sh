#!/bin/sh
# Runs every containerlab check in parallel and reports each lab's output cleanly.
set -eu
cd "$(dirname "$0")/.."

labs=$(ls labs)
pids=""
names=""
for lab in $labs; do
    mkdir -p "target/labs/$lab"
    scripts/lab.sh "$lab" check >"target/labs/$lab/check.log" 2>&1 &
    pids="$pids $!"
    names="$names $lab"
done

failed=0
set -- $names
for pid in $pids; do
    lab="$1"
    shift
    if ! wait "$pid"; then
        echo "=== LAB FAILED: $lab ===" >&2
        cat "target/labs/$lab/check.log" >&2
        failed=1
    else
        echo "=== LAB OK: $lab ==="
        cat "target/labs/$lab/check.log"
    fi
done
exit "$failed"
