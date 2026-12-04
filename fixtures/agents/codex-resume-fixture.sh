#!/bin/sh
set -eu

# The runtime's subscription limits read (agent.limits) speaks
# `codex app-server` over pipes, outside any terminal.
if [ "${1-}" = app-server ]; then
    IFS= read -r _
    printf '%s\n' '{"id":1,"result":{}}'
    IFS= read -r _
    IFS= read -r request
    # The hook trust read (agent.hookTrust): Cate's hook in the requested
    # checkout, untrusted until the fixture home holds `hooks-trusted`.
    case $request in
    *'"hooks/list"'*)
        cwd=$(printf '%s\n' "$request" | /usr/bin/sed 's/.*"cwds":\["\([^"]*\)".*/\1/')
        trust=untrusted
        if [ -f "${CODEX_HOME-}/hooks-trusted" ]; then trust=trusted; fi
        printf '{"id":2,"result":{"data":[{"cwd":"%s","errors":[],"hooks":[{"sourcePath":"%s/.codex/hooks.json","handlerType":"command","command":"CATE_HOOK_PROVIDER=codex fixture agent-hook","enabled":true,"trustStatus":"%s"}]}]}}\n' "$cwd" "$cwd" "$trust"
        exit 0
        ;;
    # The approval config read: the reviewer the fixture home names, or
    # Codex's default (the user) when it names none.
    *'"config/read"'*)
        config='{}'
        if [ -f "${CODEX_HOME-}/approvals-reviewer" ]; then
            config="{\"approvals_reviewer\":\"$(/bin/cat "$CODEX_HOME/approvals-reviewer")\"}"
        fi
        printf '{"id":2,"result":{"config":%s,"origins":{}}}\n' "$config"
        exit 0
        ;;
    esac
    IFS= read -r _
    printf '%s\n' \
        '{"id":2,"result":{"account":{"type":"chatgpt","planType":"plus"}}}' \
        '{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":25,"windowDurationMins":300},"secondary":{"usedPercent":60,"windowDurationMins":10080}}}}'
    exit 0
fi

: "${CATE_PROVIDER_FIXTURE:?private fixture directory}"
: "${CATE_PROVIDER_BRIDGE:?native hook bridge}"
: "${CATE_PROVIDER_TRANSCRIPT:?private transcript path}"
: "${CODEX_HOME:?private Codex home}"
: "${HOME:?private fixture home}"
: "${CATE_SOCKET:?runtime socket}"
: "${CATE_TOKEN:?terminal caller credential}"

test -t 0 && test -t 1 && test -t 2 || exit 70
test "$CATE_AGENT_PROVIDER" = codex
fixture=$CATE_PROVIDER_FIXTURE

if [ "${1-}" = resume ]; then
    test $# = 2 && test "$2" = fixture-session || exit 71
    pwd -P > "$fixture/resume-cwd"
    printf 'CATEAGENTRESUMED\n'
    printf '%s\000' "$@" >> "$fixture/resume-argv"
    : > "$fixture/resume-ready"
    # The native probe's turn: a prompt and a shell step, then Stop once
    # the probe has seen the step.
    if [ -n "${CATE_PROVIDER_SIGNALS-}" ] && [ -f "$fixture/resume-turn-1.json" ]; then
        CATE_HOOK_PROVIDER=codex "$CATE_PROVIDER_BRIDGE" agent-hook < "$fixture/resume-turn-1.json"
        # A context chip probe observes an active agent before its first prompt.
        if [ -z "${CATE_PROVIDER_CONTEXT_CHIP-}" ]; then
            for hook in 2 3; do
                CATE_HOOK_PROVIDER=codex "$CATE_PROVIDER_BRIDGE" agent-hook < "$fixture/resume-turn-$hook.json"
            done
            while [ ! -f "$CATE_PROVIDER_SIGNALS/codex-turn-observed" ] && [ ! -f "$fixture/resume-exit" ]; do
                /bin/sleep 0.01
            done
            CATE_HOOK_PROVIDER=codex "$CATE_PROVIDER_BRIDGE" agent-hook < "$fixture/resume-turn-stop.json" || true
        fi
    fi
    if [ -n "${CATE_PROVIDER_EXPECT_RESUMED_INPUT-}" ]; then
        IFS= read -r resumed_input
        test "$resumed_input" = "$CATE_PROVIDER_EXPECT_RESUMED_INPUT" || exit 72
        printf 'CATEAGENTRESUMEDINPUT\n'
        : > "$fixture/resume-input"
    fi
    while [ ! -f "$fixture/resume-exit" ]; do
        /bin/sleep 0.01
    done
    exit 0
fi

if [ -f "$fixture/exit" ]; then
    # A later start (the native probe's agent placed from the canvas): it
    # reports no hook, so its thread shows what `hooks/list` says.
    pwd -P > "$fixture/placed-cwd"
    printf 'CATEAGENTPLACED\n'
    while [ ! -f "$fixture/resume-exit" ]; do
        /bin/sleep 0.01
    done
    exit 0
fi
pwd -P > "$fixture/start-cwd"
printf 'CATEAGENTBEFORE\n'
if [ ! -f "$fixture/unverified" ]; then
    /bin/cat "$fixture/header" > "$CATE_PROVIDER_TRANSCRIPT"
    CATE_HOOK_PROVIDER=codex "$CATE_PROVIDER_BRIDGE" agent-hook < "$fixture/payload"
fi
: > "$fixture/ready"
while [ ! -f "$fixture/exit" ]; do
    # A hook the test asks this provider process to report.
    if [ -f "$fixture/hook.json" ]; then
        CATE_HOOK_PROVIDER=codex "$CATE_PROVIDER_BRIDGE" agent-hook < "$fixture/hook.json" > /dev/null
        /bin/mv "$fixture/hook.json" "$fixture/hook-sent.json"
    fi
    /bin/sleep 0.01
done
