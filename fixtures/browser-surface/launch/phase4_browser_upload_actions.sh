# Appended to a generated /bin/sh wrapper whose assignments are set by the Rust fixture.
set -eu
if [ "${1:-}" != browser ] || [ "${2:-}" != snapshot ]; then
    exec "$cli" "$@"
fi

root=${0%/*}
run_browser() {
    "$cli" browser "$@" --target browser-cli-fixture
}
await_text() {
    run_browser wait --text "$1" --timeout 8000
}

{
    run_browser goto "$origin" --tab 1
    wait_for_browser_navigation "Browser upload controls"
    case "$variant" in
        multi)
            printf 'one' > first.txt
            printf 'two' > second.txt
            run_browser upload --name Files --exact ./first.txt ./second.txt
            await_text "Selected files: first.txt, second.txt"
            ;;
        drop)
            printf 'drop me' > dropped.txt
            run_browser upload --role region --name "Drop zone" --exact --drop ./dropped.txt
            await_text "Dropped files: dropped.txt"
            ;;
        chooser)
            printf 'picture fixture' > picture.png
            run_browser upload --role button --name "Choose a picture" --exact ./picture.png
            await_text "Picked files: picture.png"
            run_browser click --role button --name "Reset picture" --exact
            await_text "Picked files: none"
            run_browser click --role button --name "Choose a picture" --exact > "$root/chooser.log"
            /usr/bin/grep -F 'cate browser upload chooser' "$root/chooser.log"
            run_browser upload chooser ./picture.png
            await_text "Picked files: picture.png"
            ;;
        outside)
            if run_browser upload --name Files --exact "$root/outside.txt" > "$root/refusal.log" 2>&1; then
                printf '%s\n' 'The Browser accepted a file outside the workspace.'
                exit 1
            fi
            /bin/cat "$root/refusal.log"
            /usr/bin/grep -F 'outside.txt is outside the files this workspace can read' "$root/refusal.log"
            await_text "Selected files: none"
            ;;
        *) exit 2 ;;
    esac
} > "$root/actions.log" 2>&1

# Give the outer fixture its normal authenticated snapshot-step receipt.
exec "$cli" browser tabs --json --target browser-cli-fixture
