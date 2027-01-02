#!/bin/sh
# Runs every fuzz target, all at the same time, and says what failed.
#
#   fuzz/run.sh [seconds for each one] [targets]      (an hour and all, unless told)
#
# What they learn and what fails is kept out of the repository, in
# $OPENPDFREADER_FUZZ or ~/.cache/openpdfreader-fuzz. Each one uses one core and
# 2 GB of memory at most.
set -eu
seconds=${1:-3600}
[ $# -eq 0 ] || shift
folder=${OPENPDFREADER_FUZZ:-${XDG_CACHE_HOME:-$HOME/.cache}/openpdfreader-fuzz}
targets=${*:-lists page_content replace_text save_and_merge}
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="$folder/target"
# Without this lopdf takes every core, for files too small to gain from it.
export RAYON_NUM_THREADS=1

mkdir -p "$folder"
python3 fuzz/seeds.py "$folder"
cargo +nightly fuzz build

for target in $targets; do
    mkdir -p "$folder/failures/$target"
    cargo +nightly fuzz run "$target" "$folder/corpus/$target" -- \
        -artifact_prefix="$folder/failures/$target/" -max_total_time="$seconds" \
        -rss_limit_mb=2000 -malloc_limit_mb=1000 -timeout=20 -max_len=40000 \
        >"$folder/$target.log" 2>&1 &
    eval "process_$target=$!"
done

failed=0
for target in $targets; do
    eval "process=\$process_$target"
    if wait "$process"; then
        echo "$target: nothing failed. $(grep '^Done' "$folder/$target.log" || true)"
    else
        failed=1
        echo "$target: FAILED, see $folder/$target.log and $folder/failures/$target"
    fi
done
rm -f /dev/shm/openpdfreader-fuzz-*.pdf
exit $failed
