#!/usr/bin/env sh
# The whole demo: teamwork, a human stop, the three attacks, and the AI agent runs.
set -eu
cd "$(dirname "$0")"
cargo build -q --offline --locked
bin=target/debug/dumroo-agent-network
show() { printf '\n=== %s ===\n' "$*"; }

for run in demo stop "attack impersonation" "attack fake-reviews" "attack bad-work"; do
    show "$run"
    # shellcheck disable=SC2086
    $bin $run
done

show "human control: stop before the reconcile stage"
printf 'y\nn\n' | $bin demo --step

show "human control: stop while an agent is still working (stop file after 2 seconds)"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
public=$($bin keygen "$work/slow.key")
echo "ai-calc owner-ai reconcile $public sleep 30" > "$work/agents.txt"
(sleep 2 && touch "$work/stop") &
$bin demo --agents "$work/agents.txt" --stop-file "$work/stop"

for run in teamwork bad-work impersonation; do
    show "AI agent run, replayed from a live Claude subagent: $run"
    $bin demo --replay "transcripts/$run"
done
