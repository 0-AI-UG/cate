# The shared tab can publish its navigation before the page driver mounts it.
wait_for_browser_navigation() {
    attempts=0
    while [ "$attempts" -lt 16 ]; do
        if reply=$(run_browser wait --text "$1" --timeout 8000 2>&1); then
            printf '%s\n' "$reply"
            return 0
        fi
        case "$reply" in
            *'did not run the operation (the tab changed first)'*|*'did not run the operation (the page is not running)'*)
                attempts=$((attempts + 1))
                /bin/sleep 0.15
                ;;
            *)
                printf '%s\n' "$reply" >&2
                return 1
                ;;
        esac
    done
    printf '%s\n' "$reply" >&2
    return 1
}
