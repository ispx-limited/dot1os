#!/bin/sh
# Says how much of the code the tests of `make test` run. Run by `make coverage`.
#
# The core gives a manager nothing of its environment, so the managers do not know where their
# counts should go, and leave them where they were started. They are taken along from there.
# A process that a test kills leaves none, so the true numbers are a little higher.
set -eu
cargo llvm-cov --locked --workspace --no-report
number=0
for left in crates/*/default_*.profraw; do
    [ -e "$left" ] || continue
    number=$((number + 1))
    mv "$left" "target/llvm-cov-target/dot1os-manager-$number.profraw"
done
cargo llvm-cov report --summary-only | awk '/^TOTAL/ || $1 ~ /[.]rs$/ { printf "%-34s %8s of lines\n", $1, $10 }'
