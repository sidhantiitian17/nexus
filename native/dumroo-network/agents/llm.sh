#!/usr/bin/env sh
# An agent run by any model command that reads a prompt on stdin and prints the answer,
# for example:  export LLM_CMD="ollama run llama3"
# usage: llm.sh KEY_FILE AGENT_ID
set -eu
request=$(mktemp)
trap 'rm -f "$request"' EXIT
cat > "$request"
answer=$(sh -c "${LLM_CMD:?set LLM_CMD to your model command}" < "$request")
printf '%s\n' "$answer" | "$DUMROO_BIN" sign "$1" "$2" "$request"
