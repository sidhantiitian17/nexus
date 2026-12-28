#!/usr/bin/env sh
# An agent that lives in another program (a chat window, a coding agent, a person).
# The request is left in a folder as <name>.request; the script waits for <name>.answer.
# A plain answer is signed with the agent's key. An answer that starts with "AGENT " is
# sent exactly as written, which is how a bad agent can try to send anything it likes.
# Whoever can write in FOLDER speaks for this agent, like holding its key: give each agent
# its own folder that others cannot write to.
# usage: mailbox.sh KEY_FILE AGENT_ID FOLDER
set -eu
umask 077
mkdir -p "$3"
box="$3/$2.$$"
cat > "$box.tmp"
mv "$box.tmp" "$box.request"
while [ ! -f "$box.answer" ]; do sleep 1; done
if head -n 1 "$box.answer" | grep -q '^AGENT '; then
    cat "$box.answer"
else
    "$DUMROO_BIN" sign "$1" "$2" "$box.request" < "$box.answer"
fi
