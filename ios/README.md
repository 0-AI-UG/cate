# Cate for iOS

A native SwiftUI app over the Rust client core (`crates/cate-mobile`), which it
drives through a small C interface (`Cate/Core/CateCore.h`).
`docs/architecture.md` says what belongs where. The app runs beside the released
Cate app: its own bundle id and name, links on the Rust Cate Connect's host
(`CATE_CONNECT_HOST`) and the `cate-beta://` scheme.

## Build

The Xcode build compiles the core with Cargo, which needs the Rust targets:

```bash
brew install xcodegen
rustup target add aarch64-apple-ios-sim aarch64-apple-ios
cd ios
xcodegen generate          # writes Cate.xcodeproj (not checked in)
open Cate.xcodeproj
```

`CATE_CARGO_TARGET_DIR` sets where the core is built (`target/ios-core`
otherwise).

From the command line (if `xcode-select` points at the Command Line Tools,
prefix with `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`):

```bash
xcodebuild -project Cate.xcodeproj -scheme Cate -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' -derivedDataPath build \
  ARCHS=arm64 CODE_SIGN_IDENTITY=- build
```

Ad-hoc signing (`CODE_SIGN_IDENTITY=-`) gives the simulator build its
entitlements; an unsigned build (`CODE_SIGNING_ALLOWED=NO`) compiles but
cannot use the Keychain, so the core fails to start.

## Signing

Signing is in `Signing.xcconfig`: the app is `com.0ai.cate.beta.ios` (its
extension `com.0ai.cate.beta.ios.notifications`) on team `F7PH54XQ6J`, with push
(`Cate/Cate.entitlements`); pushes also need Cate Connect with that team's
APNs key (`CATE_CONNECT_APNS_*`, see the cate-connect README).

To run on your own phone with your own team (a free personal team cannot sign
push or another team's App IDs), copy `Local.xcconfig.example` to
`Local.xcconfig` (not checked in) and set your team id: the build gets its own
bundle id and `Cate/CateLocal.entitlements`, without push. Everything else
works, banners while the app is open included.

## UI tests

The chat pagination regression uses the real chat view with 40 mock messages
and checks insertion positions and scrolling across page boundaries:

It also checks incoming text while reading and dragging, bottom following,
and keyboard resizing.

```bash
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcodebuild \
  -project ios/Cate.xcodeproj -scheme CateChatUITests \
  -destination 'platform=iOS Simulator,name=Cate Chat Test' \
  -parallel-testing-enabled NO CODE_SIGN_IDENTITY=- test
```

For manual inspection, launch a Debug build with `--chat-scroll-fixture`.
The fixture and its position readout are excluded from Release builds.

The other files in `Tests` need no simulator: each names the `swiftc` command
that runs it on the Mac in its first line.
