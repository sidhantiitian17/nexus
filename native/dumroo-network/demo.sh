#!/usr/bin/env sh
# The whole demo: teamwork, a human stop, and the three attacks.
set -eu
cd "$(dirname "$0")"
for run in demo stop "attack impersonation" "attack fake-reviews" "attack bad-work"; do
    printf '\n=== %s ===\n' "$run"
    # shellcheck disable=SC2086
    cargo run -q --offline --locked -- $run
done
printf '\n=== human control: stop before the reconcile stage ===\n'
printf 'y\nn\n' | cargo run -q --offline --locked -- demo --step
