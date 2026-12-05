# The private desktop fixture invokes the authenticated caller with browser snapshot.
set -eu
if [ "${1:-}" != browser ] || [ "${2:-}" != snapshot ]; then
    exec "$cli" "$@"
fi
root=${0%/*}
export TMPDIR="$root"
run_browser() { "$cli" browser "$@" --target browser-cli-fixture; }
run_steps() {
    run_browser goto "$origin" --tab 1
    wait_for_browser_navigation 'Save fixture'
    if [ "$mode" = document ]; then
        snapshot=$(run_browser snapshot)
        printf '%s\n' "$snapshot"
        find=$(run_browser find --role textbox --name 'Fixture text' --exact)
        printf '%s\n' "$find"
        input_id=$(printf '%s\n' "$find" | /usr/bin/sed -nE 's/.*id=([0-9]+).*/\1/p' | /usr/bin/head -n 1)
        test -n "$input_id"
        run_browser fill "$input_id" 'fixture content'
        run_browser click --role button --name 'Save fixture' --exact
        run_browser wait --text 'Saved: fixture content' --timeout 4000
        href=$(run_browser attr --role link --name 'Fixture documentation' --exact href)
        printf '%s\n' "$href" | /usr/bin/grep -F '/documentation'
        paragraph_id=$(printf '%s\n' "$snapshot" | /usr/bin/sed -nE '/Fixture paragraph/s/.*id=([0-9]+).*/\1/p' | /usr/bin/head -n 1)
        test -n "$paragraph_id"
        run_browser select-text "$paragraph_id" cedar
        screenshot=$(run_browser screenshot)
        printf '%s\n' "$screenshot"
        image=${screenshot##* saved to }
        /usr/bin/python3 -c 'from pathlib import Path; import sys; assert Path(sys.argv[1]).read_bytes().startswith(b"\x89PNG\r\n\x1a\n")' "$image"
        run_browser snapshot --screenshot
    else
        run_browser hover '[30,180]'
        run_browser wait --text 'Hovered fixture' --timeout 4000
        run_browser drag '[30,180]' '[90,195]'
        run_browser wait --text 'Dragged fixture' --timeout 4000
        run_browser check --role checkbox --name 'Fixture checkbox' --exact
        run_browser wait --text 'Checked: true' --timeout 4000
        run_browser select --name 'Fixture color' --exact Blue
        run_browser wait --text 'Color: blue' --timeout 4000
        run_browser click --role button --name 'Open fixture dialog' --exact > "$root/dialog-click.log" 2>&1 &
        trigger=$!
        trap 'kill "$trigger" 2>/dev/null || true' EXIT
        /bin/sleep 1
        run_browser dialog accept
        wait "$trigger"
        trap - EXIT
        run_browser wait --text 'Dialog accepted' --timeout 4000
        run_browser console | /usr/bin/grep -F 'phase4 fixture console receipt'
        run_browser network | /usr/bin/grep -F '/fixture-network'
    fi
}
run_steps > "$root/page-operation.log" 2>&1
exec "$cli" browser tabs --json --target browser-cli-fixture
