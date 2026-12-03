#!/bin/sh
set -eu

: "${CATE_PROVIDER_FIXTURE:?fixture directory}"
: "${CATE_PROVIDER_BRIDGE:?native hook bridge}"
: "${CATE_AGENT_PROVIDER:?provider identity}"
: "${HOME:?isolated fixture home}"
: "${CATE_SOCKET:?runtime socket}"
: "${CATE_TOKEN:?terminal caller credential}"

test -t 0 && test -t 1 && test -t 2 || exit 70

fixture=$CATE_PROVIDER_FIXTURE
printf '%s\000' "$PWD" "$HOME" "$CATE_AGENT_PROVIDER" "${CODEX_EXEC_SERVER_URL-unset}" "$@" > "$fixture/argv"
if [ -n "${CATE_PROVIDER_TRANSCRIPT:-}" ]; then
    printf '%s\n' \
        '{"type":"session_meta","payload":{"id":"fixture-session"}}' \
        '{"type":"event_msg","payload":{"type":"user_message","message":"fixture prompt"}}' \
        > "$CATE_PROVIDER_TRANSCRIPT"
fi
: > "$fixture/ready"

for index in 0 1 2; do
    while [ ! -f "$fixture/send-$index" ]; do
        /bin/sleep 0.01
    done
    if [ -f "$fixture/command-$index" ]; then
        /bin/sh "$fixture/command-$index" < "$fixture/payload-$index"
    else
        CATE_HOOK_PROVIDER="$CATE_AGENT_PROVIDER" "$CATE_PROVIDER_BRIDGE" agent-hook < "$fixture/payload-$index"
    fi
    : > "$fixture/accepted-$index"
done

if [ -n "${CATE_PROVIDER_TRANSCRIPT:-}" ]; then
    while [ ! -f "$fixture/append-transcript" ]; do
        /bin/sleep 0.01
    done
    printf '%s' '{"type":"event_msg","payload":{"type":"agent_message","message":"fixture reply"}}' \
        >> "$CATE_PROVIDER_TRANSCRIPT"
    : > "$fixture/transcript-line-staged"
    while [ ! -f "$fixture/complete-transcript-line" ]; do
        /bin/sleep 0.01
    done
    printf '\n' >> "$CATE_PROVIDER_TRANSCRIPT"

    while [ ! -f "$fixture/replay-session-start" ]; do
        /bin/sleep 0.01
    done
    /bin/sh "$fixture/command-0" < "$fixture/payload-0"
    : > "$fixture/session-start-replayed"
fi

while [ ! -f "$fixture/exit" ]; do
    /bin/sleep 0.01
done
