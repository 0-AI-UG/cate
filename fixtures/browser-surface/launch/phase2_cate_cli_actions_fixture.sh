#!/bin/sh
# Runs inside the fixture runtime's real PTY with its inherited caller credentials.
set -eu

cli=$1
mode=$2
root=${HOME:?}
target=browser-cli-fixture

fail() {
    printf '%s\n' "$1" > "$root/browser-cli.failure"
    exit 1
}

wait_for_file() {
    attempts=0
    while [ ! -f "$root/$1" ]; do
        [ "$attempts" -lt 250 ] || fail "timed out waiting for $1"
        attempts=$((attempts + 1))
        /bin/sleep 0.1
    done
}

run_browser() {
    step=$1
    shift
    if "$cli" browser "$@" --json --target "$target" \
        > "$root/browser-cli-$step.json" 2> "$root/browser-cli-$step.err"; then
        : > "$root/browser-cli-$step.ready"
    else
        status=$?
        printf '%s\n' "$status" > "$root/browser-cli-$step.exit"
        fail "$step"
    fi
}

[ -n "${CATE_SOCKET:-}" ] && [ -n "${CATE_TOKEN:-}" ] || fail "missing inherited Browser CLI credentials"
wait_for_file browser-cli-origin
IFS= read -r address < "$root/browser-cli-origin"
run_browser before tabs
run_browser load goto "$address" --tab 1
wait_for_file browser-cli-drive

if [ "$mode" = snapshot ]; then
    run_browser snapshot snapshot --screenshot
    exit 0
fi

run_browser click click 48 36
run_browser type type "hello cate"
run_browser press press enter
run_browser after tabs
