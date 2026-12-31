#!/bin/sh
set -eu

: "${CATE_PROVIDER_FIXTURE:?fixture directory}"
: "${CATE_PROVIDER_NAME:?provider identity}"
: "${CATE_HOOK_ENDPOINT:?where Cate listens}"
: "${CATE_HOOK_TOKEN:?terminal report token}"
: "${HOME:?isolated fixture home}"
: "${CATE_SOCKET:?runtime socket}"
: "${CATE_TOKEN:?terminal caller credential}"

cate_hook() {
    { printf '{"agentId":"%s","terminalId":"%s","pid":%s,"payload":' "$1" "$CATE_TERMINAL_ID" "$$"; /bin/cat; printf '}'; } |
        /usr/bin/curl -sS --fail --noproxy '*' -o /dev/null -H "authorization: Bearer $CATE_HOOK_TOKEN" --data-binary @- "$CATE_HOOK_ENDPOINT/hook"
}

test -t 0 && test -t 1 && test -t 2 || exit 70

fixture=$CATE_PROVIDER_FIXTURE
# Cate's launcher of Pi adds its extension first.
if [ "${1-}" = --extension ]; then shift 2; fi
printf '%s\000' "$PWD" "$HOME" "${CODEX_EXEC_SERVER_URL-unset}" "$@" > "$fixture/argv"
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
    cate_hook "$CATE_PROVIDER_NAME" < "$fixture/payload-$index"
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
    cate_hook "$CATE_PROVIDER_NAME" < "$fixture/payload-0"
    : > "$fixture/session-start-replayed"
fi

while [ ! -f "$fixture/exit" ]; do
    /bin/sleep 0.01
done
