#!/bin/bash
# Builds the private Direct fixture runtime for the app probe. Other work can
# change the checkout while the engine builds, and an app built from a later
# protocol then fails mid-run. The engine and the app share these crates, so
# this records their digest and the app probe refuses a different copy.
#
#   eval "$(ios/fixtures/uniffi/direct_engine.sh)"
#   ios/fixtures/uniffi/run.sh --candidate-app-probe

shared_sources_digest() (
    cd "$1" &&
        find crates/cate-client/src crates/cate-model/src crates/cate-protocol/src \
            crates/cate-transport/src -type f -name '*.rs' | LC_ALL=C sort |
        xargs shasum -a 256 | shasum -a 256 | cut -d ' ' -f 1
)

build_direct_engine() {
    set -euo pipefail
    local root before after binary
    root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)
    before=$(shared_sources_digest "$root")
    binary=$(cd "$root" && cargo test --locked -p cate-engine --test direct_runtime --no-run \
        --message-format=json | python3 -c '
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message.get("reason") == "compiler-artifact" and message.get("executable") \
            and message["target"]["name"] == "direct_runtime":
        print(message["executable"])
')
    after=$(shared_sources_digest "$root")
    if [[ -z "$binary" || "$before" != "$after" ]]; then
        printf 'The shared crates changed while the Direct fixture runtime built. Build again.\n' >&2
        return 1
    fi
    printf 'export CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN=%q\n' "$binary"
    printf 'export CATE_MOBILE_PROBE_SHARED_SOURCES=%q\n' "$after"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    build_direct_engine
fi
