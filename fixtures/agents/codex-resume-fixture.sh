#!/bin/sh
set -eu

# The runtime's subscription limits read (agent.limits) speaks
# `codex app-server` over pipes, outside any terminal.
# Cate's bridge would have a server of its own; this one has none.
[ "${1-}:${2-}" != app-server:--listen ] || exit 1
if [ "${1-}" = app-server ]; then
    IFS= read -r _
    printf '%s\n' '{"id":1,"result":{}}'
    IFS= read -r _
    IFS= read -r request
    IFS= read -r _
    printf '%s\n' \
        '{"id":2,"result":{"account":{"type":"chatgpt","planType":"plus"}}}' \
        '{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":25,"windowDurationMins":300},"secondary":{"usedPercent":60,"windowDurationMins":10080}}}}'
    exit 0
fi

: "${CATE_PROVIDER_FIXTURE:?private fixture directory}"
: "${CATE_HOOK_ENDPOINT:?where Cate listens}"
: "${CATE_HOOK_TOKEN:?terminal report token}"
: "${CATE_PROVIDER_TRANSCRIPT:?private transcript path}"
: "${CODEX_HOME:?private Codex home}"
: "${HOME:?private fixture home}"
: "${CATE_SOCKET:?runtime socket}"
: "${CATE_TOKEN:?terminal caller credential}"

cate_hook() {
    { printf '{"agentId":"%s","terminalId":"%s","pid":%s,"payload":' "$1" "$CATE_TERMINAL_ID" "$$"; /bin/cat; printf '}'; } |
        /usr/bin/curl -sS --fail --noproxy '*' -o /dev/null -H "authorization: Bearer $CATE_HOOK_TOKEN" --data-binary @- "$CATE_HOOK_ENDPOINT/hook"
}

test -t 0 && test -t 1 && test -t 2 || exit 70
fixture=$CATE_PROVIDER_FIXTURE

if [ "${1-}" = resume ]; then
    test $# = 2 && test "$2" = fixture-session || exit 71
    pwd -P > "$fixture/resume-cwd"
    printf 'CATEAGENTRESUMED\n'
    printf '%s\000' "$@" >> "$fixture/resume-argv"
    : > "$fixture/resume-ready"
    while [ ! -f "$fixture/resume-exit" ]; do
        /bin/sleep 0.01
    done
    exit 0
fi

pwd -P > "$fixture/start-cwd"
if [ -n "${CATE_PROVIDER_LIVE_SIGNALS-}" ]; then
    printf 'CATEAGENTLIVE\n'
else
    printf 'CATEAGENTBEFORE\n'
fi
if [ ! -f "$fixture/unverified" ]; then
    /bin/cat "$fixture/header" > "$CATE_PROVIDER_TRANSCRIPT"
    cate_hook codex < "$fixture/payload"
fi
if [ -n "${CATE_PROVIDER_LIVE_SIGNALS-}" ] && [ -f "$fixture/live-prompt.json" ]; then
    cate_hook codex < "$fixture/live-prompt.json"
    cate_hook codex < "$fixture/live-tool.json"
fi
: > "$fixture/ready"
if [ -n "${CATE_PROVIDER_LIVE_SIGNALS-}" ] && [ -f "$fixture/live-stop.json" ]; then
    while [ ! -f "$CATE_PROVIDER_LIVE_SIGNALS/codex-turn-observed" ] && [ ! -f "$fixture/exit" ]; do
        /bin/sleep 0.01
    done
    cate_hook codex < "$fixture/live-stop.json"
fi
if [ -n "${CATE_PROVIDER_EXPECT_LIVE_INPUT-}" ]; then
    IFS= read -r input
    test "$input" = "$CATE_PROVIDER_EXPECT_LIVE_INPUT" || exit 72
    : > "$CATE_PROVIDER_LIVE_SIGNALS/codex-input-received"
    printf 'CATEAGENTLIVEINPUT\n'
fi
while [ ! -f "$fixture/exit" ]; do
    # A hook the test asks this provider process to report.
    if [ -f "$fixture/hook.json" ]; then
        cate_hook codex < "$fixture/hook.json" > /dev/null
        /bin/mv "$fixture/hook.json" "$fixture/hook-sent.json"
    fi
    /bin/sleep 0.01
done
