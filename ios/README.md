# Cate for iOS

## App Review recording

`scripts/record-ios-review.mjs` drives the installed app on a real iPhone
through an existing Appium XCUITest session. `ios/review-demo.json` is the
timed walkthrough; omitting `--record` rehearses it without capturing video.
It requires the paired `cate-review-demo` workspace canvas, with `README.md`
and `Terminal 1` already on the canvas. The sample folder is
`/private/tmp/cate-review-demo`; no personal projects should be used.

For the prepared session on this Mac:

```bash
node scripts/record-ios-review.mjs \
  --session-file /private/tmp/cate-phone-automation/session.json \
  --plan ios/review-demo.json --record
```

Leave the phone unlocked and in Cate. The runner checks the foreground app
throughout the sequence and discards the take if it detects another app or
an action fails. Successful takes and wall-clock action timings are saved locally in
`/private/tmp/cate-review-recordings`, without uploading them. Inspect every
finished take before sharing it. `Ctrl+C` discards an in-progress take.
Appium's captured video may have a different duration from the wall clock;
the JSON timings describe the automation run, not exact video timestamps.
Use `--inspect` to print visible controls and `--tap 'Label'` to rehearse a
single action. The temporary Appium server and signed WebDriverAgent must
still be running; a new Appium session requires updating the session file.

For the pairing video, create a fresh code in the sample workspace's Share
dialog and put it in a private file outside the repository (mode `0600`).
On the phone, open Add → Join a workspace before recording. This keeps
unrelated saved workspace names out of the video. Then run:

```bash
node scripts/record-ios-review.mjs \
  --session-file /private/tmp/cate-phone-automation/session.json \
  --plan ios/review-pairing.json \
  --pairing-code-file /private/tmp/cate-phone-automation/pairing-code.txt --record
```

The pairing plan enters the code, joins the workspace, opens its real README,
and shows the connected settings. Codes are single-use, so a rehearsal needs
its own fresh code. The code is never logged by the runner or stored in the
plan. The video shows the code being entered; only share a successful take,
after the code has been consumed. Remove the private code file afterward.

This is a supplementary screen recording. Apple's required-hardware review
guidance asks for camera footage of the physical device pairing and
interacting with the hardware. Video-only review is not guaranteed; retain
working desktop installation and pairing instructions for the reviewer.

The mobile shell (architecture 15, `shells/mobile`). The app is native
SwiftUI; the client core runs headless in a hidden `WKWebView`
(`Cate/Core/Web/core.js`, built from `src/shells/mobile/core` by
`npm run build:mobile`). The bridge and the core API are
`src/shells/mobile/contract.ts`.

- `Cate/Core/`: the core's host (`CoreHost`), the bridge (`ShellBridge`),
  device storage, mDNS, and loopback routing for web views (`LoopbackPorts`).
- `Cate/App/`: the UI (iOS 26, Liquid Glass). One native navigation stack
  starts at `HomeView`, with agents and commands waiting for the person
  under Threads, followed by the Workspaces list. Workspace rows show
  connection status and let people close, reopen or forget workspaces.
  The core builds the threads and matches search for both sections.
  The toolbar opens this device's settings and joining. The full
  connection state (`ConnectionLabel`) is in the workspace's banner and
  settings. The New Agent button asks which connected workspace when there
  are several. A notification opens the agent's chat directly. A
  workspace as Cate lays it out (`WorkspaceView`, `PlaceViews`): one of its
  dock's panels on screen at a time, picked in a row of chips under the
  title. The title menu, available while connected, can add a surface picker
  to the dock, open the selected panel's agent chat, start an agent in the dock
  or close the panel. The panels share the canvas background. A canvas
  panel shows a map of its panels where they sit on the theme's canvas and
  grid, each a neutral tile (its kind, title, where it is, an agent's
  changed lines; an agent's title shimmers while it works), drawn at the
  map's scale so it is the same at every zoom; UIKit pans and pinches it
  natively and the map is laid out again at the new scale when a pinch
  ends. While the workspace has parallel worktrees a tile shows its
  checkout's name (the main one included) and a 1.5pt outline in its color,
  and a faint wash in the tint the core gives the panel (`MobilePanel.tint`:
  the desktop's rule and its `worktreeTint` setting) (`Worktrees` holds the
  worktree picker). Connections (relations) are neutral dashed
  lines; a small handle at a line's middle removes it. Tap a tile to zoom
  into its panel, long-press it to move it, drag its `+` handle (a note's
  too, or an area's port) onto another tile, note or port to connect them; a tile's `…` menu moves the panel to
  another worktree (as its screen's toolbar does) or sets when it sends
  context (the modes and their names come from the core,
  `MobileCoreState.contextModes`). Connections are made
  only on the map. The canvas and its grid continue behind the workspace
  title and panel switcher. The bottom bar starts
  a new agent on the canvas. `+` adds a panel to the dock, or places it
  on the canvas on screen: the map zooms out to the desktop's recommended
  spots (`canvas.plan`) and a tap on one puts it there.
  A new agent goes where you are looking. Each agent has a chat
  (`AgentChatView`), available from Threads or the agent's panel. A new
  agent starts from an empty chat whose box picks a
  terminal agent and offers a new worktree in Git workspaces. The header
  names the workspace and worktree and opens the terminal. Its changed-line counts open the
  agent's review. A blocked agent's question shows as
  a card that opens its terminal, and `AgentStatusLine` on the composer's action row is the
  desktop's status line: the panels and notes whose context flows here and the
  panels it flows to (each opens or disconnects;
  the desktop's insert reference pastes into a terminal view, which the
  chat has none of), context mode and a hooks issue. The workspace's own
  screen (who else is here, keep-awake and alerts, closing or stopping it,
  each asked in the core's words);
  notifications (`Notifier`: banners, push registration, Reply); and one view
  per panel type: terminal (SwiftTerm, with the theme's terminal text and ANSI colors), files (the shared buffer as text,
  previews, a file browser), browser (a `WKWebView` in the workspace's
  data store), diff review, canvas (its map) and surface (the
  type picker).
  Colors come from the core's active theme (`core.theme`, Graphite by
  default): `Theme.swift` gives views a `Palette` of named colors through the
  environment, applies the theme's appearance and accent at the root and
  tells the core the system's appearance; worktree colors arrive resolved.

- `Notifications/`: the notification service extension, which opens each
  push sealed for this device; `Shared/` holds the push key (a Keychain group
  both targets share) and the code that opens a push.

Signing is in `Signing.xcconfig`: the shipped app is `com.0ai.cate.ios` (its
extension `com.0ai.cate.ios.notifications`) on team `F7PH54XQ6J`, with push
(`Cate/Cate.entitlements`); pushes also need Cate Connect with that team's
APNs key (`CATE_CONNECT_APNS_*`, see the cate-connect README).

To run on your own phone with your own team (a free personal team cannot sign
push or another team's App IDs), copy `Local.xcconfig.example` to
`Local.xcconfig` (not checked in) and set your team id: the build gets its own
bundle id and `Cate/CateLocal.entitlements`, without push. Everything else
works, banners while the app is open included.

## Build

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

```bash
brew install xcodegen
cd ios
xcodegen generate          # writes Cate.xcodeproj (not checked in)
open Cate.xcodeproj
```

From the command line (if `xcode-select` points at the Command Line Tools,
prefix with `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`):

```bash
xcodebuild -project Cate.xcodeproj -scheme Cate -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' -derivedDataPath build \
  CODE_SIGN_IDENTITY=- build
```

Ad-hoc signing (`CODE_SIGN_IDENTITY=-`) gives the simulator build its
entitlements; an unsigned build (`CODE_SIGNING_ALLOWED=NO`) compiles but
cannot use the Keychain, so the core fails to start.
