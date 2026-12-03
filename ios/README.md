# Native iOS shell

`ios/App` contains the native application and scene entry points.
`ios/Cate.xcodeproj` builds the Cate application. Its app target consumes
the generated Swift files and the matching static XCFramework from
`CATE_BINDINGS_DIR`. Set `MARKETING_VERSION` to the Cargo workspace
product version for a direct Xcode build.

The shared Rust bridge in `crates/cate-mobile` exposes an
owned navigation snapshot with each scene's selection and pending open, plus
the device's recent and sidebar lists. The bridge uses the shared client history
for restore, forget, and sidebar ordering.

Run `ios/fixtures/uniffi/run.sh` on Apple Silicon to generate the isolated Swift
bindings and run the navigation checks in an iOS simulator. The probe installs a
UIKit app that exercises open and recent workspace selection, close, restore,
and forget through the generated bindings, then captures a screenshot.

Use `ios/fixtures/uniffi/run.sh --store-only` to run the Swift pairing,
device identity, and enrollment fixture on Apple Silicon. It uses an injected
store and needs neither generated bindings nor a simulator build.

Use `ios/fixtures/uniffi/run.sh --candidate-simulator-probe` to run the
same native checks against the patched dependency candidate.
The `--candidate-xcframework-probe` mode also packages and links the
candidate's device and simulator libraries for test consumers.
Use `ios/fixtures/uniffi/run.sh --candidate-app-probe` to build the Cate
app target for both SDKs and capture its ready Welcome screen in a disposable
simulator. This mode generates the Native Direct bindings for the app.
It also runs the installed Keychain and Direct relaunch fixture in the same
simulator when `CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN` is supplied.
The fixture interrupts the first device setup after its Keychain reservation,
then relaunches the app and verifies that it establishes the same identity
and clears the provisional key. The recovered identity pairs with the
private fixture runtime and restores its workspace after another relaunch.

Welcome lists saved Direct pairings for the current device, ordered by
recent opens. A row carries the exact saved publication and revalidates it
before using the authenticated runtime to resolve its workspace folder.
Each workspace has a stable history identity. The previously selected
workspace keeps its existing history identity.

The generated-binding command-line fixture also drives document and trust
initialization, an explicit decline, same-scene reconnect, and rejection of
late callbacks. Its scripted peer uses the shared Rust RPC types. The
workspace enters history only after its matching document and trust state
are settled.

The candidate host and simulator probes can run the same lifecycle against
an authenticated Direct runtime on loopback. Set
`CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN` to the
absolute path of the prepared `cate-engine` `direct_runtime` test
executable. The script starts its ignored
`mobile_workspace::serve_mobile_swift_direct_fixture` case when the Swift
binary is ready and shuts down the private runtime after the test.

```sh
CATE_MOBILE_SWIFT_DIRECT_FIXTURE_BIN=/absolute/path/to/direct_runtime \
  ios/fixtures/uniffi/run.sh --candidate-simulator-probe
```

For the installed app probe, build the runtime with
`ios/fixtures/uniffi/direct_engine.sh` right before the probe. It prints the
exporter path and a digest of the crates the runtime shares with the app. The
probe refuses to start when its copy of those crates differs, since another
change to the checkout during the builds would fail the run mid-way.

```sh
eval "$(ios/fixtures/uniffi/direct_engine.sh)"
ios/fixtures/uniffi/run.sh --candidate-app-probe
```

The simulator probe starts a fresh runtime after boot. Its command-line
fixture verifies document synchronization, decline, reconnect, and expiry
of the old transport attachment. It records the simulator result in
`reports/` alongside the separate UIKit navigation fixture.
With the same exporter, the probe also installs an app that uses the workspace
controller. Its buttons drive Open, Cancel, Decline, Reconnect, and Close
against a fresh private engine. The probe records the installed app's result
and a screenshot.

The installed app first generates an Ed25519 key in a unique Keychain
service inside a disposable simulator. The runner sends only the public pin
to the private engine, which issues a single-use portable Direct invitation.
On the next launch, the app loads the key from Keychain. The fixture enters
the code in the secure UIKit field and presses Confirm Pairing. The
enrollment owner redeems the invitation and saves the acknowledged
pairing. The shared scene owner resolves the folder over the authenticated
runtime connection using that same saved pairing. The invitation fixture
supplies no workspace path. The workspace controller then saves history.
After the runner removes the connection file, a third process restores
the identity, pairing, and history from
Keychain before reconnecting. Injected storage tests cover competing
creation, interrupted publication, corrupt records, and delayed cleanup
after a pairing refresh. The first device setup reserves its generated key
in the private preparation record. A retry after interrupted publication
finishes the same identity and removes the temporary copy of the key.

The app embeds the `CateNotifications` service extension. It opens each push
sealed for this device with the key from `ios/Shared/PushKey.swift` and keeps
the generic alert when the push cannot be opened. With the Direct fixture
harness, `--candidate-app-probe` checks the embedded extension for both SDKs
and runs a local push stand-in: the app creates its push key in an isolated
Keychain service, the runtime push service seals agent and notice events for
it, and the extension class opens the resulting APNs payloads in the
installed app.

Physical-device execution, push registration with the runtime, delivery
through Cate Connect and APNs, the shared Keychain group entitlement, and
shipping binding and signing approval remain pending.
