# macOS browser launch broker

Embed the broker under
`Cate.app/Contents/XPCServices/CateBrowserBroker.xpc/Contents/MacOS/cate-browser-broker`
with bundle identifier `com.cate.app.browser-broker`, package type `XPC!`, and
`XPCService.ServiceType` set to `Application`. The client opens that embedded
service with `xpc_connection_create`. The broker looks up only
`Cate.app/Contents/MacOS/cate-browser-host`.

In release bundles the broker verifies its own Apple signing chain and signing
identifier, derives its team from the signing information, and checks the
enclosing `com.cate.app` signature against the same team. It then requires that
identity on each client connection before activation. The client requires the
broker identifier and its own signing team. Missing or mismatched release teams
fail before the service accepts requests.

The native development supervisor can stage an owner-private `Cate Dev.app`
with a `dev.cate.development.run-` identifier and the signed Boolean marker
`CateAllowAdHocBrowserBroker`. This mode checks the exact app, service and host
paths and their ad hoc signatures. Each side pins the other's CodeDirectory
hash and checks the executable path of the sender using the message audit
token. An initial authentication exchange sends no profile or handles. This
mode trusts the local user who owns the private bundle and requires the native
message audit API.

Run `python3 -B fixtures/browser-surface/launch/adhoc_broker_test.py` to
exercise the production client and broker with a disposable routed host.

The client uses one connection per browser child. Every reply carries a
`status` unsigned integer. Zero means success and nonzero values are errno
codes.

| Request `op` | Request fields | Success reply fields |
| --- | --- | --- |
| `authenticate` | None. Used by the ad-hoc development client before launch. | None |
| `launch` | `profile` absolute owner-private directory, optional `pdf-assets` and `diagram-assets` absolute paths. A page host sets `surface-probe` and supplies a `private-endpoint` Mach send right, `dial-port` unsigned integer from 1 to 65535, and 32-byte `dial-token` data. | `host-pid` unsigned integer, `stdin` writable XPC FD, `stdout` readable XPC FD, `stderr` readable XPC FD carrying the host's error output |
| `wait` | None | `exit-code` signed integer, or `-1` when signaled. `signal` signed integer, or zero on normal exit. A pending wait completes when the child exits. |
| `terminate` | None | The broker requests termination. The client can use `wait` for the exit result. |

The broker's serial queue scopes the registered Mach slot to one spawn and
restores the slot before another launch. The browser sends any IOSurface
rights directly to the client's receive port. The client still authenticates
the child and handles the ordinary browser nonce bootstrap over the returned
pipes. The broker owns asynchronous reaping. A disconnected client triggers
SIGTERM and then SIGKILL if its child still owns the PID after two seconds.
The broker starts every host through `sandbox-exec`. The policy in `main.m`
denies by default and adds the system baseline, installed fonts, the host's own
program and resources, its profile and, for a page host, its connector's port.
The host keeps its PID, pipes and registered Mach slot.
The page host receives exactly `CATE_PAGE_DIAL_PORT` and `CATE_PAGE_DIAL_TOKEN`
in its environment. The port is decimal and the token uses lowercase hex.
Other browser launches receive an empty environment. The Desktop copies a
bounded 64 KiB prefix of the host's error output to its own diagnostics and
drains the rest, so a noisy host never blocks on a full pipe.

Compile with a macOS 26 or newer SDK. The executable requires macOS 12 or later.

```sh
mkdir -p target/browser-broker
xcrun clang -fobjc-arc -Wall -Wextra -Werror -mmacosx-version-min=12.0 \
  native/browser-broker/main.m -framework Foundation -framework Security \
  -o target/browser-broker/cate-browser-broker
```

A standalone run must exit with status 1. The native GPU launch fixture under
[`fixtures/browser-surface/launch`](../../fixtures/browser-surface/launch/)
exercises the app-scoped transfer with scratch signatures and a separate test
broker. The production broker's positive startup requires a signed Cate bundle.

## Native client companion

`client.h` exposes an opaque client and asynchronous launch, receive, wait,
terminate, and destroy operations. Launch uses the configured release or
development peer authentication described above. The client returns owned
close-on-exec pipe descriptors and the authenticated child PID. Destruction
cancels the connection while pending callbacks retain their own lifetimes.

After the browser's normal nonce bootstrap and a successful numbered pull,
pass the exact control sequence and expected dimensions to the native
receiver. It validates the Mach message shape, kernel sender PID, sequence,
IOSurface format, stride, and sizes. The returned surface has one owned retain.
The receiver retires the connection on a malformed frame, sender mismatch,
or timeout.

The reviewed [macOS Rust binding](../../crates/cate-desktop/src/browser/macos_broker.rs)
owns the FFI declarations and raw conversions. It returns owned pipe
descriptors and an owned surface wrapper and maps callbacks into one-shot
completions. A completion still consumes and releases returned resources
after the caller drops its future. The workspace uses `BrowserFrameProbe` on
the adopted Tokio pipes. GPUI keeps the imported surface alive through the GPU
copy, and the control session releases that exact source sequence when the copy
completes.

Compile and run the focused native client fixture on macOS with IOSurface
access.

```sh
mkdir -p target/browser-broker
xcrun clang -fobjc-arc -Wall -Wextra -Werror -mmacosx-version-min=12.0 \
  native/browser-broker/client_test.m -framework Foundation -framework Security \
  -framework CoreVideo -framework IOSurface -lbsm \
  -o target/browser-broker/client-test
target/browser-broker/client-test
```

The dial environment fixture uses a plain child to inspect the exact inherited
entries after native spawn.

```sh
stage=$(mktemp -d "$PWD/target/browser-broker-dial.XXXXXXXX")
mkdir -m 700 "$stage/profile"
xcrun clang -Wall -Wextra -Werror -DCATE_BROWSER_DIAL_WITNESS \
  native/browser-broker/dial_test.m -o "$stage/child"
xcrun clang -fobjc-arc -Wall -Wextra -Werror -mmacosx-version-min=12.0 \
  native/browser-broker/dial_test.m -framework Foundation -framework Security \
  -o "$stage/dial-test"
"$stage/dial-test" "$stage/child" "$stage/profile"
```
