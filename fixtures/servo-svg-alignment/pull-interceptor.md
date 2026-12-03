# Servo Net pull interceptor fixture

The experimental overlay adds a native response decision beside Servo Net's
buffered embedder message. A caller opting in through `fetch_async_with_pull`
receives an exact-length body's demand callback with the Fetch response
metadata. Net reads at most 64 KiB per credit and keeps one credit outstanding
until that chunk is ready to publish. The ordinary Fetch path rejects the
decision before reading the source. The overlay includes the matching Servo
facade changes for buffered messages.

The in-process Net fixture exercises the interceptor, FetchThread, resource
thread and real Servo response and demand callbacks. It verifies headers
before the first read, one chunk per credit, a second request completing while
the first read is blocked, and one terminal callback. It verifies that
canceling a Fetch, sending a duplicate credit, and dropping an idle demand
endpoint retire delivery. The mismatch and short-input cases verify rejection
before exposing demand and a terminal error without partial bytes,
respectively. The upstream buffered interception test runs against the same
overlay.

The Net fixture uses its own locked test graph. The
[native PDF replay](pull-native.md) uses the full candidate lock and adds
the Script consumer, host PDF route, and native WebView fixture. IPC mode,
renderer memory and signed Desktop acceptance have separate gates. Shipping
the overlay requires replayed corresponding source, host notices, and a new
native receipt.

The replay uses the reviewed Servo 0.8.0 sources in
`target/pdf-preview-398/servo` and three checksum-pinned archives. The archive
URLs and hashes are available from the pin commands in `compose.py`. Provide
`sea-query-rusqlite-0.8.0.crate`, `sea-query-derive-1.0.0.crate`, and
`servo-malloc-size-of-0.8.0.crate` in the archive directory. [Fixture lock](../../reports/rewrite-401-net-fixture.Cargo.lock)

```sh
out=$(mktemp -d "$PWD/target/servo-pull-interceptor.XXXXXXXX")
python3 -B fixtures/servo-svg-alignment/prepare-pull-interceptor.py \
  --stage target/pdf-preview-398/servo \
  --archives target/servo-net-pull-inputs \
  --lock reports/rewrite-401-net-fixture.Cargo.lock \
  --out "$out"
manifest="$out/sources/servo-net-0.8.0/Cargo.toml"
CARGO_HOME="$out/cargo" cargo fetch --locked --manifest-path "$manifest" \
  --target aarch64-apple-darwin
CARGO_HOME="$out/cargo" CARGO_TARGET_DIR="$out/build" CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline --manifest-path "$manifest" --test main \
  --features test-util,devtools pull_
CARGO_HOME="$out/cargo" CARGO_TARGET_DIR="$out/build" CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline --manifest-path "$manifest" --test main \
  --features test-util,devtools test_fetch_request_intercepted
```
