#!/bin/bash
set -euo pipefail

if [[ $# != 2 || $(uname -s) != Darwin ]]; then
    printf 'Usage on macOS: bash %s <ipc-channel-0.23.1.crate> <uuid-1.29.3.crate>\n' "$0" >&2
    exit 2
fi

fixture="$(cd "$(dirname "$0")" && pwd -P)"
root="$(cd "$fixture/../.." && pwd -P)"
evidence="$root/reports/servo-embedding-probe"
lock="$evidence/compatibility-ipc-uuid-after.Cargo.lock"
expected="1ee56071487915deb7883fb6a665e1091c5bcaca2c102799d2edc5cd2308dd9e"
actual="$(shasum -a 256 "$lock" | cut -d ' ' -f 1)"
if [[ $actual != "$expected" ]]; then
    printf 'Focused IPC lock checksum mismatch\n' >&2
    exit 1
fi

mkdir -p "$root/target"
probe="$(mktemp -d "$root/target/servo-ipc-smoke.XXXXXXXX")"
trap 'rm -rf -- "$probe"' EXIT
python3 -B "$fixture/review-ipc-uuid.py" \
    --lock "$evidence/compatibility-workspace-icu21-svg-font.Cargo.lock" \
    --ipc "$1" --uuid "$2" --patch "$probe/ipc-uuid.patch" > "$probe/source-review.json"
cmp "$probe/ipc-uuid.patch" "$fixture/ipc-uuid.patch"
tar -xzf "$1" -C "$probe"
patch --batch --fuzz=0 -p1 -d "$probe" < "$probe/ipc-uuid.patch"
mkdir "$probe/src"
cp "$fixture/ipc-uuid-smoke.rs" "$probe/src/main.rs"
cp "$lock" "$probe/Cargo.lock"
cat > "$probe/Cargo.toml" <<'TOML'
[package]
name = "probe-ipc-uuid"
version = "0.1.0"
edition = "2024"

[features]
force-inprocess = ["ipc-channel/force-inprocess"]

[dependencies]
ipc-channel = { path = "ipc-channel-0.23.1" }
uuid = "=1.29.3"

[workspace]
exclude = ["ipc-channel-0.23.1"]
TOML

cd "$root"
export CARGO_HOME="$probe/cargo" CARGO_TARGET_DIR="$probe/build"
export CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cargo --version
host="$(rustc -vV | sed -n 's/^host: //p')"
printf 'Native target %s, focused lock %s\n' "$host" "$expected"
cargo fetch --locked --target "$host" --manifest-path "$probe/Cargo.toml"

run_probe() {
    cargo build --locked --offline --target "$host" --manifest-path "$probe/Cargo.toml" "$@"
    python3 - "$probe/build/$host/debug/probe-ipc-uuid" <<'PY'
import os
import signal
import subprocess
import sys

with subprocess.Popen(sys.argv[1:], start_new_session=True) as probe:
    try:
        status = probe.wait(timeout=20)
    except subprocess.TimeoutExpired:
        os.killpg(probe.pid, signal.SIGKILL)
        probe.wait()
        raise
    sys.exit(status)
PY
}

run_probe
run_probe --features force-inprocess
cmp "$lock" "$probe/Cargo.lock"
