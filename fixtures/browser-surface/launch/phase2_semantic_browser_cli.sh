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

# The regular outer readiness check verifies this live caller receipt.
exec "$cli" browser tabs --json --target browser-cli-fixture
