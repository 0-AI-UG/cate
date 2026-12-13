# App-scoped macOS browser launch fixture

The app owns the private Mach receive right. It gives only a send right to an
embedded application XPC service. The broker registers that right around a
single child launch, restores its service slot, and returns the child's PID
and real control pipe descriptors. The app authenticates the sender PID in the
kernel audit trailer of the child's surface message. Both XPC peers require the
other's fixture-specific signing identifier.

Run on macOS 12 or later with access to app-scoped XPC and the graphics device.

```sh
python3 -B fixtures/browser-surface/launch/run.py
python3 -B fixtures/browser-surface/launch/run.py --host /absolute/path/to/cate-browser-host
python3 -B fixtures/browser-surface/launch/run.py --host /absolute/path/to/routed/cate-browser-host --routed-frames
python3 -B fixtures/browser-surface/launch/run.py --host /absolute/path/to/cate-browser-host --frames
```

The runner ad hoc signs a temporary app under `target/browser-surface/` and
removes the app and profile when it exits. It launches the exact optional host
binary from its supplied path. The synthetic case verifies four CGL colors
through Metal. The host case uses the browser control bootstrap and opcode 8,
checks the two loopback colors, and verifies that closing stdin releases the
host. The numbered case reuses one WebView, renders a second page with
swapped colors, and verifies both the second frame and the retained first
surface. A copy of the signed client outside the app bundle must fail to
connect.

To build the real host, reconstruct the pinned Servo candidate and apply the
Derive More compatibility patch as described in the
[candidate replay](../../servo-svg-alignment/release-source-evidence.md#approved-servo-release-candidate).
At the attachment step, use `attach-native-surface` with the same pinned
archives. This adds the [macOS paint patch](../../servo-svg-alignment/macos-iosurface-publish.patch)
to the 0.8.0 Servo Paint API source. Its macOS dependency points to Mach2
0.6.0, which is already pinned in the candidate.

```sh
fixtures=fixtures/servo-svg-alignment
python3 -B "$fixtures/compose.py" attach-native-surface --out "$probe" --archives "$archives"
python3 -B "$fixtures/audit-approved-candidate.py" \
  "$PWD" "$probe/workspace" "$audit_directory" --native-surface
(
  cd "$probe/workspace"
  CATE_BUILD_ID=servo-native-surface MOZJS_FROM_SOURCE=1 CARGO_PROFILE_DEV_DEBUG=0 \
    cargo build --locked --offline -j 1 -p cate-browser --bin cate-browser-host \
    --features servo-native-surface
)
```

The native host accepts fixture requests after `--profile <directory>
--surface-probe` and the private pipe bootstrap. It draws the local page,
blits the framebuffer into its own IOSurface and waits for the GPU fence.
The legacy request byte 8 returns byte 0 after the host sends Mach message 3
with one IOSurface send right. Numbered request byte 9 returns a status and,
on success, a nonzero big-endian u64. Mach message 4 carries the same eight
bytes after its IOSurface descriptor. Request byte 10 followed by the exact
sequence releases the outstanding frame. Status 0 means success, 1 means
unavailable, 2 means busy, and 3 means stale release. The receiver reads
two pixels per surface for verification.
The renderer availability query continues to report unavailable for normal
Desktop browsing while the application frame path is pending.

`--routed-frames` requires a candidate built with `servo-page-routing`. The
fixture starts a private CBP1 connector and launches the candidate with
`--page-surfaces`. The advertised HTTP origin has a separate reserved port
with no listener. Each page and its required stylesheet must reach the
connector with the original authority, and unexpected dial tokens, schemes,
hosts, and ports receive denial. The native witness verifies both pages'
colors, retained pixels, a busy pull, wrong releases, and clean child exit.
With renderer status 10 or 11, the witness opens and selects separate
host-issued page slots. Each slot has its own navigation generations.
Switching back must preserve the first page's pixels without another
document request. The host accepts up to eight retained slots, refuses slot
changes while a frame is outstanding, and rejects retired IDs. Selecting
slot zero returns to the implicit page used by older clients and by PDF.
PDF rendering requires exclusive use of the shared renderer. With older
renderer statuses, both pages use the implicit slot. Once the second page
is active in that slot, attempts to reuse the first generation or assign
its URL to the active generation must return Stale.
Add `--routed-websocket` to also require a same-origin WebSocket upgrade and
masked witness message before the second stylesheet can load.

Use `--routed-frames --routed-changed-paint` with a host that supports
changed-only opcode 12. The fixture keeps one URL, navigation generation,
and viewport. Its private connector holds the page's asynchronous mutation
response until the native witness verifies the initial colors, releases its
frame, and receives status 4. A fixture-only pipe releases the response and
the page swaps the two colors. The witness checks each sequence against the
Mach message, verifies the changed pixels and the retained first surface,
then confirms that opcode 11 can still return a fresh snapshot without
revisiting the page. Servo opens every request through the same routed
authority. The Python runner reports the connector's route counts on failure.

Use `--routed-frames --routed-scroll` with a host that supports wheel opcode 13.
The routed fixture has two stacked 64-pixel sections with opposite colors.
It checks `Busy` with a frame grant outstanding, `Stale` for a wrong generation
and an out-of-viewport point, then confirms those requests leave the page still
at its first section. A valid 64-pixel downward wheel delta must return `Applied`.
Metal must see the second section in a new numbered surface
while the original surface retains its pixels. The connector checks that the
document request occurred once at the original authority.

Use `--routed-frames --routed-click` with a host that advertises renderer
capability 4 through 8 and supports click opcode 14. The fixture places a button at
the center of a 64 × 64 page. It checks `Busy` while a frame is outstanding
and `Stale` for an unrelated generation and out-of-viewport points. The
initial surface stays unchanged until a valid click runs the button's
handler. Metal then verifies swapped colors in the new surface and the
original colors in the retained first surface. The connector requires a
single document request at its original authority.

Use `--routed-frames --routed-navigation` with a host that advertises
capability 5 through 8. Clicking a centered link on the first page causes its next
pull to report the exact canonical destination. The witness rejects
adoption without a pending link, at the old or a skipped generation, or
with a different URL. It adopts the exact destination at the next
generation, confirms the old generation is retired, and verifies swapped
colors in a new 64 × 64 IOSurface while the retained first surface keeps
its colors. A fresh snapshot of the adopted page preserves those pixels.
The connector requires exactly one document request per page.

Use `--routed-frames --routed-keyboard` with a host that advertises capability
6 through 8 and supports keyboard opcode 16. The fixture clicks a centered text field
and checks `Busy` while its frame is outstanding and `Stale` for a different
navigation generation. It enters ASCII and UTF-8 text, removes the final
character with Backspace, and presses Enter. The form checks the focused
value and input history in its submit handler before swapping colors. Metal
verifies the original colors before submission and the swapped colors in a
new 64 × 64 IOSurface, while the retained first surface keeps its pixels.
The connector requires exactly one document request at its original authority.

Use `--routed-frames --routed-key-presses` with protocol version 5 for the same
form with Command-A, C, X and V (opcode 37) before the submit. The fixture checks
the text each press returns, and the page checks the cut and the paste.
Use `--routed-page-editing` instead to add undo and redo in a field, and typing,
pasting and deleting in an element with `contenteditable`. It prints PASS or
FAIL for each. The staged host fails it, because Servo does none of these yet.

Use `--routed-frames --routed-history` with renderer status 7, 8, 9, 10, or 11.
It requires a successful main-document receipt on each numbered frame.
Use `--routed-frames --routed-titles` with renderer status 8, 9, 10, or 11 to verify the
exact distinct title on each frame. The fixture reads the bounded UTF-8
title from the same control record as the sequence and matches the sequence
to the authenticated IOSurface. The connector checks the original document
and stylesheet authority for both pages.

Use `--routed-frames --routed-website-storage` to verify website storage across
live page slots and broker launches. The seed page writes `localStorage` and a
persistent script cookie, and commits a record to IndexedDB. The private origin
sets a separate persistent HttpOnly session cookie. The second page in the same child and a page in the
relaunched child send the session cookie back to the same origin. A page in a
separate profile sends no session cookie and sees none of those three values. The
session cookie remains invisible to page script. The connector requires one
request per page, and the Metal witness checks the pixels for each result.

Use `--routed-frames --routed-force-reload` to compare Reload with Force Reload
against a fresh HTTP cache entry. Ordinary Reload reuses the first response.
Force Reload requests the same address and paints the changed response.

Use `--routed-frames --routed-page-controls` to drive the host's pointer,
dialog, console and file chooser commands on a private page. The page observes
the pointer coordinates, confirms the chosen answer and reads the exact file
bytes. The fixture verifies that clearing the console removes its prior entries.
It also zooms the page to 200% and back, and reads the width and pixel ratio the
page sees after pulls that ask only for changes.

Use `--host <candidate> --pdf-stage <stage> --pdf-scan <scan.pdf>` to check
PDF capture, rendering and retirement through the private XPC broker. Use
the pinned asset stage and the four-color `scanned_pdf()` fixture from
`fixtures/pdf-viewer/verify.py`. The test imports the 900 × 700 IOSurface
over Mach, matches the sequence from the control pipe and looks for the
four scan colors. It closes the capture while its frame is leased,
verifies that the acquired pixels stay readable, and renders a replacement
under a fresh token and presentation generation. The PDF viewer must
make zero workspace connector requests.

The test broker owns only one child per connection and waits for it on the
fixture's serialized queue. A production broker would keep child reaping off
the launch queue, restrict the packaged executable and accepted arguments, and
require the release signing team and bundle identity.
