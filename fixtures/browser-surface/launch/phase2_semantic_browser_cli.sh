# The runner prepends the absolute path of the real CLI as `cli`.
set -eu
if [ "${1:-}" != browser ] || [ "${2:-}" != snapshot ]; then
    exec "$cli" "$@"
fi

root=${HOME:?}
probe() {
    step=$1
    shift
    pathname="$root/browser-semantic-$step"
    status=0
    "$cli" browser "$@" --json --target browser-cli-fixture > "$pathname.out" 2> "$pathname.err" || status=$?
    printf '%s\n' "$status" > "$pathname.exit"
}

if [ "${ax_projection:-0}" = "1" ]; then
    probe ax-projection snapshot
    exec "$cli" browser tabs --json --target browser-cli-fixture
fi

if [ "${durable_ids:-0}" = "1" ]; then
    probe durable-first snapshot
    original=$(/usr/bin/sed -nE 's/.*Durable original[^[]*\[[^]]*id=([0-9]+)\].*/\1/p' \
        "$root/browser-semantic-durable-first.out")
    probe durable-add click --role button --name 'Add sibling' --exact
    probe durable-wait wait --role button --name 'New sibling' --exact --timeout 3000
    probe durable-second snapshot
    probe durable-click-old click "${original:-0}"
    probe durable-click-unknown click 999
    exec "$cli" browser tabs --json --target browser-cli-fixture
fi

probe snapshot-with-image snapshot --screenshot
probe snapshot-without-image snapshot
observation=$(/usr/bin/sed -n 's/.*"observationId"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
    "$root/browser-semantic-snapshot-without-image.out" | /usr/bin/head -n 1)
probe baseline-reuse snapshot --observation-id "${observation:-baseline}"
probe moving click --role button --name 'Moving control' --timeout 0
probe wrapped click --role link --name 'Wrapped target' --exact
probe arm click 48 36
probe transient-cover click --role button --name 'Temporary cover target' --timeout 3000
probe persistent-cover click --role button --name 'Persistent cover target' --timeout 300
probe checked check --role checkbox --name 'Prevented checkbox'

if [ "${locators:-0}" = "1" ]; then
    probe locator-partial find --role Button --name save
    probe locator-whitespace find --name 'saved items'
    probe locator-role-only find --role textbox
    probe locator-exact find --role button --name Save --exact
    probe locator-exact-case find --role button --name save --exact
fi

# The regular outer readiness check verifies this live caller receipt.
exec "$cli" browser tabs --json --target browser-cli-fixture
