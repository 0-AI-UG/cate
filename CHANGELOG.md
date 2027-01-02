# Changelog

All notable changes to Cate will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/), and this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `cate notify` in the Rust version: with "Agents can send notifications" turned on in Settings (off by default), an agent can send you a message that shows like Cate's other notifications, on the computer and on a paired phone.
- A question of an agent in the Rust version is told as a question, for Claude Code, Codex, OpenCode and Pi alike. Where one typed answer is enough, the phone can reply from the notification.
- The phone of the Rust version says when alerts from a computer do not arrive or are turned off in iOS Settings. A sent or asked alert shows once, and the app shows notifications for agents that are not on screen while it is open.
- Answer everything an agent asks in the phone chat of the Rust version, for Claude Code, Codex, OpenCode and Pi alike: allow or deny a command, shown whole, or always allow it, with what that covers beside it. Questions are answered with their options or in your own words, also those Codex asks while it works on. The plans of Claude Code and Codex are started or sent back with what to change.
- Every tool call of an agent has its own row in the phone chat of the Rust version, in the order it happened, with the agents it started between them. The agent's own housekeeping is left out.
- The Rust version is connected directly to Claude Code, Codex, OpenCode and Pi while they run in its terminals. Codex no longer asks to approve hooks, and nothing of Cate's is written into your projects any more. What earlier versions left there is taken out. Claude Code has to be 2.1.333 or later, and Cate says so when yours is older. `codex exec` and a Codex started by its full path run as without Cate, so their status is not shown.
- A prompt sent in the Rust version while Codex opens its session, such as just after moving it to another worktree, waits for it instead of getting lost. A very short Codex turn shows in its order, and its prompt no longer shows as not taken.
- The status of an agent in the Rust version no longer sticks to working after an interrupt, a denied command or a lost message, and a prompt sent now always goes out. An agent does not ask for attention while agents it started still work, and a command Codex ended no longer shows as running in the background.
- `cate agent wait` and `list` of the Rust runtime tell when an agent waits for an approval or an answer, and `wait` no longer returns between two turns that follow each other.
- What an agent changed shows in the phone chat of the Rust version: each edit and new file with its added and removed lines, for Claude Code, Codex, OpenCode and Pi.
- The canvas in the Rust desktop shows areas and notes: an area with its name and worktree around what lies in it, a note with its text and who wrote it. The minimap and Zoom to Fit include them.
- New Note and New Area in the Rust desktop, from the canvas menu, the toolbar, the command palette or a shortcut you choose in Settings. Notes and areas are selected, moved, resized, written in place, deleted and brought back like panels. An area goes around what is selected and moves with all it holds. Deleting one asks whether what is in it goes too.
- An area in the Rust desktop can be bound to a worktree: it shows the color of the worktree, its panels move there after one question about work that would be lost, and new panels and agents in it start there. Areas and notes have no color of their own.
- An area in the Rust desktop shows how many of its agents work and wait and how many lines they changed. A click on the lines opens a Review of only this area.
- Send to Agent in the menu of a note in the Rust desktop hands its text to an agent as a prompt.
- New panels, notes and areas in the Rust desktop go to better spots: beside what they belong to, clear of notes, areas and connections, and into the area you work in, which grows when it is full. While you pick a spot, A puts an area around things that belong together.
- Settings › Canvas in the Rust desktop has Recommended spots, 0 to 6: 1 takes the best spot at once, 0 lets you click where something new goes.
- Skills lie on the canvas of the Rust desktop, as cards and lists. Drag one from the Skills menu of the toolbar onto the canvas, onto another skill to join its list, or onto a terminal or an area to put it beside that and connect it. A double click opens its SKILL.md. Taking a skill off the canvas leaves it installed.
- The Skills menu of the canvas toolbar in the Rust desktop shows the skills of the workspace. Add skill searches the catalog by repository, orders and filters it, adds any GitHub repository and removes or brings back those of Cate. Uninstall asks first and takes the skill off every canvas. Option-Command-S opens it. The Skills dialog, its button in the sidebar and its settings page are gone.
- `cate canvas skill add`, `list` and `remove` in the Rust runtime.
- `cate canvas note add`, `list`, `edit` and `remove` and `cate canvas area list` in the Rust runtime.
- A workspace in the Rust desktop can be shared with "Anywhere": a paired device then reaches it from other networks, directly where that works and through Cate Connect otherwise. What passes through the service is encrypted between the two devices. The Share dialog says when the service cannot be reached or is not set up, and the sidebar marks the workspace with a globe.
- `cate serve` of the Rust version shares a workspace of a machine without a desktop and prints a QR code and a pairing code, or one JSON line with `--json`. `--connect` makes it reachable from other networks.
- Joining a workspace in the Rust desktop says why it did not work, such as a code that was refused or expired, or a machine that is asleep or off.
- The Cate Connect service of the Rust version can be run on your own server.
- **Workspaces start empty.** The Rust runtime saves workspaces in a new format and does not carry older ones over: panels, layouts and connections have to be set up again. The old file is set aside, not deleted. Your project files are not touched.
- Window layouts in the Rust desktop belong to each device. Splitting or arranging a window no longer changes it for everyone else in the workspace, and it is still split after a restart. A panel you close and bring back with Undo returns to its pane.
- A new panel in the Rust desktop opens right after the panel you are in, when it goes into a window.
- A connection in the Rust desktop says where context goes: an agent gets what the arrow points into its terminal, and only that. A line between a terminal and another panel points at the terminal, however it was drawn, and two terminals can have one line each way. Selecting a panel lights up what flows into it and out of it.
- An agent in the Rust version is given the content of what flows to it, not only its name: the last messages of another agent, the end of a terminal's screen, the open tabs of a browser, what a Review lists, notes and skills. With Auto it gets only what is new since its last prompt. It is also told where its own context goes and how to hand work on.
- Connections in the Rust desktop start and end at notes and at the two ports of an area too: what flows into an area reaches the terminals behind it. Drag from the port of a note or an area to a terminal, to another area or to empty canvas.
- A connection in the Rust desktop is removed with a click anywhere on its line and bent by dragging it there. A mark shows where the click goes.
- Under a terminal, the Rust desktop shows the notes and skills that flow into it and, after an arrow, the panels its context goes to. It says Next message when an agent will get something new and Sent once it did. A click on it opens what the agent would get in an editor.
- An editor connected to a terminal in the Rust desktop saves by itself shortly after you type, and an editor without a file gets a draft, so the agent reads what you see.
- History in Changes of the Rust desktop shows the author of each commit and how long ago it was made.
- The branch list in Changes of the Rust desktop has a filter, puts the branch with the newest commit first and shows remote branches under their own heading. A click checks a branch out, the buttons of a row review or delete it without a question, and up to 4,096 branches are listed instead of 512.
- Worktrees made or removed in a terminal or another program appear and disappear by themselves in the Rust desktop, in every window and on every device of the workspace.
- Changes in the Rust desktop shows the diff of a file of any size up to 8 MiB at its full height in the one list of files. A diff of more than 20,000 lines or 2 MiB waits for Load large diff.
- Changes in the Rust desktop lists up to 20,000 changed files with the added and removed lines of each file up to 2 MiB, instead of refusing more than 512. The list starts at its first file.
- Changes in the Rust desktop opens on the one list of changes and tells the branch, how far it is ahead and behind, and how many files changed, with Fetch, Pull, Push and Refresh beside it. An open diff stays while the list is read again. The separate Working Tree and Staged buttons are gone.
- Each row of Changes in the Rust desktop has its own Stage, Unstage and Discard, also while whitespace is ignored. Files over 16 MiB and links are staged as `git add` does, and a file with a merge conflict shows both sides and can be staged or taken back. Discard asks first and touches only its file. A refused change says why until it is dismissed.
- The file tree in the Rust desktop shows the Git state of its files: a letter and color for a changed file, and a color for the folders it is in.
- A commit or branch comparison in the Rust desktop's Changes says what is compared, with the changed lines of each file and in total, a way back to the working changes, and Open for each file that still exists in it. Diffs open unified; Side-by-side diff is in the Display menu. A failed branch or stash command says why until it is dismissed.
- The Repository dialog of the Rust desktop shows the name and folder of the repository. With several checkouts, Changes has a button for each. The commit area stands beside the files, also while whitespace is ignored, and the pull request list has a button for the GitHub settings.
- The Changes of the Rust desktop show images up to 2 MiB, now also GIF, AVIF and SVG. Copy apply command includes binary files and patches up to 2 MiB.
- Review in the Rust desktop lists the changes by terminal, then file, then edit. Each level opens and closes, a file shows the sum of its edits, and an edit shows its commit and time. Many diffs can be open at once, and what is open stays open while new edits arrive.
- Review in the Rust desktop shows the whole recorded history. Its list, its totals and its search cover every edit, not only the latest ones.
- In Review of the Rust desktop, the arrow keys, Home, End, Enter and Space move through the changes and open and close them, and Escape leaves the search.
- Review in the Rust desktop can be read again with "Refresh Review" in the command palette. The list stays while it loads, and a diff that cannot be read says so below its own file.
- Review in the Rust desktop shows the edits of one terminal when you point at that terminal or press its number. The changes of an agent open in a new Review panel or in one that is already open, wherever you choose. The choice is stored with the panel, so other windows and a restart show the same.
- Review in the Rust desktop lists everything that changed in the checkout while Claude Code, Codex, OpenCode or Pi ran a tool, also through a shell command, a script or a sub-agent, and each edit names its tool. A file that two agents could have written is listed for both and says so. This needs a Git repository, which is only read. Edits recorded before stay readable.
- Usage history in the Rust runtime also counts the sessions in the default folder of each agent, not only those of profiles with a folder of their own.
- Review in the Rust desktop shows when an agent made an edit, whether Git still has it uncommitted or in which commit it is, with the message, and its added and removed lines. Diffs have the line numbers of the file. The whole history is kept, not the last 128 edits, and an edit may be up to 1 MiB. A change that was taken back leaves the history. Edits recorded by an earlier version stay readable.
- An open workspace of the Rust desktop keeps trying to reconnect for as long as it is open, at least every 30 seconds. After sleep or a network change it checks its connection at once. A runtime on this Mac that died starts again by itself.
- The Rust desktop connects at launch to the listed workspaces that kept running and that this device trusts, so their agents show in the sidebar at once. It starts none.
- A workspace of the Rust desktop that lost its connection shows one line, Reconnecting, with when it was last connected, and after a minute the full card. Its panels, also those in detached windows, take no typing and no clicks until it is back; then the keyboard returns to where it was. These cards are used with the arrow keys, Enter and the digits.
- A workspace of the Rust desktop that does not open says why on a card, in the words of the released app, with what helps: try again, close it, pair again with a new code, or update Cate when its runtime is newer. This includes workspaces over SSH and pairings that were revoked.
- A folder in the Rust desktop that lies in a running workspace, or contains one, offers to stop that workspace, also on an SSH machine, and to open it when the folder lies inside. It opens by itself once the other one has stopped.
- An older workspace runtime with running work asks in the Rust desktop with its version and the new one, and a card stays while the update runs. The first open of an SSH machine shows how much of the runtime is downloaded and sent, in megabytes and percent.
- Enter in the SSH password field of the Rust desktop signs in.
- The sidebar in the Rust desktop is there on every screen: on the welcome page, while a workspace opens or asks for trust, and when one failed or stopped. The opening screen names its workspace, and choosing another one leaves it.
- Choosing a workspace that is still open in the Rust desktop shows its live connection at once instead of connecting again.
- The sidebar in the Rust desktop shows the panels of every open workspace, and one click on a panel shows it in its workspace.
- A panel's row in the Rust desktop's sidebar has its agent's logo, pulses while that agent works and takes its worktree's color. A middle click closes the panel, a double click on the title renames it.
- A click on the glyph of an open workspace in the Rust desktop's sidebar folds its panels into a row of up to eight icons, and another one unfolds them.
- The row of an open workspace in the Rust desktop's sidebar has a Share button, or a mark once others on the network can join, and says why the workspace is not connected. Only a click on the name of the shown workspace renames it; its tooltip has the folder's path.
- The menu of every open workspace in the Rust desktop's sidebar shares it, opens its settings and closes its panels, and the palette lists the same actions for the shown workspace. Shift-Command-S shares it.
- The workspace picker in the Rust desktop has the keyboard at once, lists every remembered workspace with those shared with you as a group of their own, and asks before it forgets one. While a pairing code is tried the picker says Joining, and the code stays when it fails.
- The Rust desktop's Browser saves downloads in the Downloads folder, also from a workspace on another machine. Its popover shows how far each one is and can cancel it, and nothing is opened by itself.
- Files and pictures can be dropped on a page or pasted into it in the Rust desktop's Browser, up to 16 files and 32 MB.
- Logins in the Rust desktop's Browser last over a restart. A signed build keeps the key of the cookies in its own Keychain item.
- Video and audio in VP9, VP8, AV1, Opus and MP3 play with sound in the Rust desktop's Browser, and a page can fill its panel; Escape leaves it. H.264 and AAC do not play.
- The Rust desktop's Browser opens public websites, with their redirects, web sockets and files from other hosts. `localhost` stays the machine of the workspace. Private addresses of this Mac's network open only in a workspace on this Mac.
- A site whose certificate has expired, belongs to another site or comes from an unknown authority does not open in the Rust desktop's Browser. The page says which it is.
- Websites in the Rust desktop's Browser cannot lead a page to files of this Mac, and get no camera, microphone, location, clipboard or notifications.
- `cate browser snapshot` in the Rust desktop reads pages with unnamed sections. Before, it failed with too much recursion.
- The Rust desktop's Browser and its PDF preview draw with Chromium, the engine of the Electron app. Pages run in Chromium's own sandbox, in processes that end with the app. In a workspace on another machine all their connections go through Cate.
- Settings > Browser in the Rust desktop has the proxy setting: HTTP and HTTPS proxies with or without a login, SOCKS proxies, proxy scripts and a bypass list. Without one the Browser follows the proxy of the system. Workspaces on other machines take HTTP proxies only.
- The address field of the Rust desktop's Browser searches with the chosen search engine and opens addresses such as `myhost:8080`. It says so when it cannot open an address. While a page loads, its button stops the load and the page shows what has arrived. A failed page names the reason, and a page that hangs or crashed loads again.
- Links with a target, `window.open`, Command-click and middle click open a tab in the same Browser of the Rust desktop. The opened page keeps its opener and can close itself. A page opens one only right after a click or key in it.
- Pages in the Rust desktop's Browser can ask: alert, confirm and prompt appear over the page, dropdowns, colors and dates as a menu, and files with the Mac's file panel. Only the page waits. A page opens a menu or the file panel only right after a click or key in it.
- Pages in the Rust desktop's Browser get the whole mouse: hover, right and middle click, clicks with Command, Shift, Option and Control, double and triple click, and dragging to select text or move a slider. The pointer takes the shape the page asks for.
- A right click in the Rust desktop's Editor opens Cate's own menu with Cut, Copy, Paste and Select All. Plain text fields no longer open the native macOS menu.
- The cards under Needs attention in the Rust desktop have their own menu: Review Changes, Dismiss, Rename and Close Agent. A dismissed agent comes back once it has worked and waits again; a question stays until it is answered. The menu closes when its card goes.
- The Rust desktop shows a wallpaper behind the canvas: choose Headland, Mesa, Delta, Tarn, Hillside or an own image in Settings > Appearance. Of an own image Cate keeps a private copy. The picture stays still while the canvas pans and zooms, and all windows share one decoded copy.
- The Rust desktop's Editor colors the syntax of a file by its extension with the colors of the app theme.
- Command-/ toggles comments in the Rust desktop's Editor in the languages Electron knows, and Tab indents with the tabs or spaces the file already uses.
- Find and Replace in the Rust desktop's Editor match whole words and regular expressions, and Replace takes captures such as `$1`.
- Search in the Rust desktop covers the whole workspace, shows up to 2,000 results with their count, and has files to include, files to exclude and Use ignore files.
- Copy and Paste in the Rust desktop's file tree work within one workspace, for files and folders, from the menu and with Command-C and Command-V. A copy takes a free name such as "a copy.txt".
- The file tree in the Rust desktop lists folders first, then files, by name. It hides `.git`, `node_modules`, `.DS_Store` and similar folders, and symlinks, as Electron does.
- An agent started outside its terminal's checkout in the Rust desktop is marked "Outside the workspace", where Cate's integration is not installed. Nothing is typed into it, and `cate agent send` says why.

- An agent in the Rust desktop no longer shows as waiting while its next prompt is being sent, however slowly its CLI starts the turn.

- `cate panel list`, `set`, `current`, `clear`, `title` and `close` work in the Rust runtime with the arguments, output and messages of the released app. They replace `cate panels ...`, and every command takes its panel as `--panel` instead of `--target`. A command that finds no panel says why.

- `cate panel create terminal|browser|review|canvas|surface|editor` opens a panel beside the calling one in the Rust runtime and starts the shell of a new terminal. It and `cate agent start` place the panel by the rule the desktop uses for a new panel.

- `cate terminal type` and `cate terminal press` replace `cate terminal send` in the Rust runtime. They type text without Enter and press named keys, only in a terminal that is named or selected.

- `cate editor active` prints the file an Editor of the Rust runtime shows and whether it has unsaved changes.

- `cate browser press` takes any key with modifiers (`a`, `Shift+Tab`, `Meta+a`) and `cate browser scroll up|down|left|right` scrolls the page or an element by viewports in the Rust desktop. What an agent copies or cuts with a shortcut stays out of the system clipboard and is what its next paste inserts.

- The Cate CLI skill of the Rust desktop names only commands that exist, and has a reference for the browser commands.
- An agent that ran when the Rust runtime stopped, by an update, a restart or a crash, continues its session by itself: Claude Code, Codex, OpenCode and Pi.

- A workspace of the Rust runtime can run 64 terminals at once instead of 8, and the desktop shows all of them.

- In a terminal of the Rust desktop, a selection can reach beyond the screen: drag above or below the rows to scroll and select on, or press Cmd+A for everything. Scrolling keeps the selection.

- Terminals in the Rust runtime keep the scrollback you set, up to 10,000 lines, at any width. A terminal you scrolled back stays on its lines while output arrives.

- Restart Terminal, in a terminal's tab menu and the command palette of the Rust desktop, opens a fresh shell in the terminal's checkout. It asks first when a program runs there.

- When an agent or a command ends in a terminal, the Rust runtime opens a shell below its output, so the terminal stays usable. A shell you leave with `exit` stays ended.

- A terminal in the Rust desktop takes the size of its panel when it is shown, and again when the panel, the font or the interface size changes or Find opens. Canvas zoom scales the picture and leaves the size alone.

- Settings › Shortcuts in the Rust desktop changes the canvas keys too: zoom, navigation, panning, arrangement, selection and tools. A changed zoom key also zooms a focused Browser's page. Command with the arrow keys and Control-Space now reach a focused terminal or text field. A shortcut that another action already has says "Also bound to" that action and offers to clear it there.

- Settings › Availability in the Rust desktop names the computer the workspace runs on. On a server that does not sleep, it recommends keeping the workspace available and says nothing about staying awake.

- Workspaces paired from another computer show that computer's name in the Rust desktop's sidebar and workspace list.

- Settings › CLI in the Rust desktop has the switch Agents can control Cate, on from the start, and Agents can use saved passwords. While it is on every agent learns of the `cate` command by itself. While it is off a `cate` call says which switch to turn on. The switches that installed the skill and allowed control, whose values are not carried over, and Reinstall skill are gone.

- A web page in the Rust desktop takes the keyboard when you go to its Browser, open an address or choose its tab, without a click in the page. A page that changes by itself leaves a field you type in alone, and an open dialog or menu keeps the keyboard.

- Going back to a Browser on its start page in the Rust desktop puts the keyboard in the address field, by a click on it or its tab, also in a split or after selecting it with an arrow key, Reveal, Next or Previous Panel, or Enter on the selected panel.

- Workspaces on another computer stand out in the Rust desktop sidebar, with a server or globe glyph and the computer's name. The list of workspaces running in the background is read again only while Cate is in front, and at once when you come back.

- The Rust desktop Share dialog shows a pairing QR code and link, and lists every device that opened the workspace with its name and when it was last there.

- The Rust desktop asks whether to keep waiting or reload when it stops responding. Editor text that has not reached its workspace holds the reload back.

- Settings › Availability in the Rust desktop names the terminals and agents that Stop Workspace ends and keeps the question current while it is open. When nothing runs, the workspace stops without a question. It also shows who is connected and which paired devices cannot connect once the workspace stops.

- `cate agent start --panel` runs an agent in an idle terminal, and `--new-worktree` creates a worktree for it first.

- Refresh in the Usage view also downloads current model prices.

- The Rust desktop Repository overlay lists your GitHub pull requests with search, sort, filters and sign-in through the GitHub CLI, and opens one in its own worktree.

- Settings › GitHub in the Rust desktop shows the GitHub CLI account and signs in. The Repository overlay shows the checkout's remote, lets you pick another and links to its GitHub pages.

- Open in Cate shows what the pull request itself changed and opens a terminal in its worktree. It uses your own Git and the GitHub CLI.

- Discarding a worktree in the Rust desktop, or cleaning up missing ones, asks about each running program and unsaved file first. A panel that starts new work meanwhile stays open.

- Merge into Primary and Update from Primary in the Rust desktop use your own Git setup, with your merge settings, hooks, merge drivers and signing. A merge into the primary checkout that stops on conflicts is aborted.

- While the Rust desktop discards or restores a worktree or checks out a pull request, terminals in your other worktrees start at once.

- Terminals, agents, the Editor and the rest of a workspace in the Rust desktop go on while Git waits for your hooks. Withdrawing trust or ending the workspace's runtime stops such a Git and leaves an unfinished merge as it is. The Repository view loads again after every Git operation, also a refused one.

- Git hooks in the Rust desktop may take as long as they need while they print something. Git is stopped after two minutes without output, and a merge into the primary checkout is then taken back.

- Desktop browser status queries distinguish an answering control process from an available renderer.

- The Unix desktop owns one browser host per workspace and reaps it on workspace close or device exit.

- The Unix desktop can launch and reap a browser host over private control pipes.

- Confirmed Stop can shut down a shared workspace and notify its admitted clients. A changed client membership requires fresh confirmation.

- Admitted workspace control connections can receive a durable Stop notice before shutdown.

- A desktop window can Start its selected stopped workspace using the displayed epoch.

- Local and selected machine reconnects can recover the stopped epoch from durable evidence after a disconnect.

- A deliberate runtime stop survives desktop relaunch for local and selected machine workspaces and requires an explicit Start for the recorded epoch.

- The Unix desktop can deliberately stop a sole-client runtime through its workspace window.

- Selected machine startup identifies the active workspace when a requested remote folder overlaps its root.

- Unix desktop startup identifies the active workspace when a requested local folder overlaps its root.

- First-open workspace trust decisions are scoped to the initiating desktop window.

- Desktop busy-runtime approval is bound to the workspace and window that displays the prompt.

- Desktop navigation reconciles window selection with saved sidebar membership and withdraws outdated window requests.

- Saved local and machine workspaces can be reopened through the Unix desktop workspace owner.

- Unix desktop workspace history combines local opens and prepared machine workspaces in one recent list and sidebar order.

- The Unix desktop remembers synchronized local workspaces with durable recency and independent sidebar order.

- A fresh Unix desktop can install its bundled signed engine archive for offline workspace startup.

- The Unix desktop device owner composes durable identity, engine selection, workspace recovery and optional feed checks.

- Unix desktop workspaces can react to periodic signed-feed updates while their existing connection remains live.

- Unix release tooling can prepare a channel feed for offline signing and verify the signed feed against its native archive.

- Unix desktop release selection verifies a signed channel feed and binds the selected archive to the exact release manifest.

- Unix desktop release selection can install a verified engine archive and use it for guarded local workspace updates.

- The Unix desktop can fetch, verify, and cache signed engine archives for reuse and retention.

- Unix desktop retention can prune archive-installed engines through the device pin store and a local signed package cache.

- Unix pruning can retire archive-installed builds using a local cache of signed packages.

- Unix release tooling can retire an archive-installed engine build using its signed contents and managed build lease.

- Unix release tooling can install a signed archive as a complete immutable managed engine build.

- Native Unix release tooling verifies detached archive signatures, pinned contents, and both staged executable identities.

- Native Unix release tooling can assemble a reproducible engine archive from signed engine assets, a matching CLI, and a pinned skill catalog.

- Release builds can derive a shared build ID from the committed source tree, lockfile, and bundled asset manifest.

- Native Unix release tooling can stage an engine and its exact manifest bytes for offline signing.

- Unix developers can launch an isolated headless engine run, stop it by run ID, and clean its disposable data after verified exit.

- The Unix machine picker backend can carry one verified release from host setup through folder selection and workspace startup.

- First-time Unix machine setup can download signed engine assets for the detected host and skip the binary download when the host already has the verified build.

- A fresh Unix machine can report its native target and install a signed Cate bootstrap before opening a workspace.

- Unix SSH machine commands can share a private OpenSSH control connection for their desktop prompt scope.

- Unix machine commands can route SSH authentication prompts to a device-owned desktop prompt port.

- The Unix desktop can save responding SSH machines, reopen their last folder, and forget saved entries in device-local picker state.

- The machine adapter accepts typed SSH destinations and supported options, with round-trip formatting for the workspace picker.

- The machine adapter discovers SSH config aliases and installed WSL distributions for the workspace picker.

- The Unix machine bootstrap can list and create folders through the desktop machine connection before a workspace runtime starts.

- The Unix machine workspace can repair an older incompatible engine through its bridge, with explicit approval when the engine retains work.

- The Unix machine workspace automatically updates an older idle engine and exposes a one-use approval before restarting a busy engine.

- The Unix machine workspace can stage a signed engine before an idle restart and verify the requested build in a fresh runtime epoch while retaining the desktop session.

- The Unix desktop machine launcher opens the shared document session, transfers bulk workspace resources, and reconnects to a running engine without starting one.

- The Unix desktop can open a machine workspace bridge with validated SSH or WSL command arguments, upload the signed engine if the host reports it missing, and reconnect within the same startup deadline.

- The Unix desktop can stream verified engine releases to a machine installer, verify the reported build, and cancel the installer command.

- The Unix machine host can receive signed engine builds over stdin and start a selected build through the stdio bridge when no workspace runtime answers.

- The Unix workspace driver can repair a busy incompatible engine after explicit approval and rechecks that no compatible workspace clients are connected before shutdown.

- The Unix workspace driver can repair an older incompatible engine that supports the local repair channel by verifying the selected signed replacement and restarting an idle runtime.

- The Unix desktop workspace driver can apply an explicit approval to update a busy engine. The engine rechecks that the workspace has one client and drains running work while retaining recoverable drafts.

- The Rust desktop checks each older compatible workspace connection against the saved engine selection and reports the verified restart through workspace progress events.

- **Rust desktop idle runtime replacement** verifies and launches the requested signed engine, then confirms its build and a fresh epoch before reporting completion.

- **Rust idle runtime update commit** (native compatibility 50) rechecks the epoch, admitted clients, and active work before ordered shutdown.

- **Rust runtime update readiness** (native compatibility 49) reports idle, busy, and shared states to admitted workspace clients.

- **Rust workspace startup from device selection** uses the saved verified engine when the workspace needs a new runtime.

- **Rust current engine selection** records the verified native build in the device store and uses it with persisted pins during pruning.

- **Rust device engine pins** persist installation-scoped build pins and apply them during native pruning.

- **Rust installed engine pruning** discovers unused signed builds while preserving the selected build, supplied pins, and live engine leases.

- **Rust installed bridge lifetime leases** protect a build through stdio forwarding and detached engine exit when the Unix bridge receives an installation root.

- **Rust installed engine retirement** removes an explicitly selected unused build from a lease-managed Unix installation root.

- **Rust installed engine lifetime leases** protect a selected build through native startup and detached engine shutdown.

- **Rust runtime startup logs** retain detached engine lifecycle events and roll over oversized logs on startup.

- **Rust terminal history expiry** (native compatibility 48) lets layout undo continue past an evicted terminal close.

- **Rust layout undo after reconnect** keeps conditional undo and redo available after a same-runtime snapshot that contains only newer peer edits.

- **Rust detached window close undo** (native compatibility 47) restores a detached window with its stateless panels and finished terminal screens in one operation.

- **Rust terminal continuation after undo** preserves command eligibility across a recoverable close so the restored session can start a configured shell with fresh receipts and credentials.

- **Rust finished terminal close undo** (native compatibility 46) retains final output for explicit recoverable closes and reopens it without running the command again.

- **Rust terminal screen retirement** fences cached screen replies and waiting views as soon as their owning panel closes.

- **Rust stateless panel close undo** (native compatibility 45) restores closed surfaces, canvases and their relations when the affected docks still match.

- **Rust title and relation undo** (native compatibility 44) adds conditional title and relation changes to document history.

- **Rust split sizing and mixed layout history** (native compatibility 43) adds conditional split resize undo and records moves and geometry changes together.

- **Rust panel move batch history** (native compatibility 42) undoes and redoes multi-panel moves atomically across the affected docks.

- **Rust panel placement undo and redo** (native compatibility 41) restores collapsed splits and detached windows for single-panel moves. A newer change to either affected dock prevents the inverse.

- **Rust canvas geometry undo and redo** (native compatibility 40) restores confirmed coordinate and size changes conditionally, preserving newer peer geometry.

- **Rust desktop undo history** tracks acknowledged edits per buffer and keeps undo and redo available across reconnects to the same workspace with the same device.

- **Rust collaborative text undo and redo** (native compatibility 39) reverses confirmed changes by the editing participant, preserves peer text, and records each inverse for restart recovery.

- **Rust find and replace** (native compatibility 38) locates literal matches in a verified draft and replaces one or all matches in one revision-checked edit.

- **Rust three-way text merge** (native compatibility 37) combines independent draft and disk line edits using the accepted base retained across restart. Overlapping edits remain open for manual resolution.

- **Rust Save As overwrite** (native compatibility 36) requires confirmation of the previewed destination. The save checks that confirmation before publication, preserves the original draft, and records the destination and confirmation for recovery.

- **Rust Save As** (native compatibility 35) can publish a draft to a new workspace path and return the destination for opening as a distinct buffer. Durable receipts bind the destination while the original shared buffer keeps its own path and history.

- **Rust missing-file recreation** (native compatibility 34) lets a recovered draft be saved to its absent original path. Creation cannot overwrite an existing path, and a durable receipt can be reconciled across restart.

- **Rust draft discovery** (native compatibility 33) lets desktop sessions list and recover retained text buffers after restart, including unsaved drafts whose original files were deleted.

- **Rust open-buffer disk reconciliation** (native compatibility 32) brings external changes into clean open buffers and exposes conflicts on dirty buffers. Missing and unreadable files preserve the last accepted text.

- **Rust live text heads** (native compatibility 31) let a desktop session observe another user's edits, conflict metadata, and save state while it runs editor commands on the same connection. Idle watches hold neither a text worker nor a bulk slot.

- **Rust connected text buffers** (native compatibility 30) let admitted workspace clients open the same file, submit version-bound UTF-8 splices, inspect conflicts, and prepare and recover saves over the file protocol. Text snapshots use verified, connection-owned bulk captures. Desktop workspace sessions now drive these commands alongside existing file and document traffic and retain unresolved write intents for explicit recovery.

- **Rust native text saves** bind existing-file writes to an observed buffer version and disk baseline. A durable operation and atomic exchange retain the previous file until publication is verified. Explicit reconciliation can finish interrupted publication, and retries reuse recorded outcomes without replacing the file again.

- **Rust private text recovery**: native file buffers authenticate and publish bounded full checkpoints before adopting changes. Causal history, actor/resource identity, disk baselines and conflict text survive restart and real process death. Missing or altered recovery/key evidence fails closed; publication conflicts retain current text and participant proposals. Canceled waiters retain actual publication ownership. This private recovery path does not admit arbitrary wire checkpoints. File saves, append journals, client offline drafts and editing UI remain pending.

- **Rust native file buffers**: the existing file owner now composes a bounded shared CRDT registry. Canonical aliases and hard links join one buffer; native participants retain their own proposals, clean disk refresh preserves history, and dirty conflicts keep both texts until an observed reload, keep or supplied-merge resolution. One blocking worker retains its endpoint through cancellation; open buffers retain idle runtimes and shutdown drains actual work. File saves, client offline drafts, network synchronization and editing UI remain pending.

- **Rust collaborative text foundation**: pure UTF-8 splice and identity contracts plus a native Automerge adapter support trusted shared seeds, concurrent in-memory editing, exact generated-checkpoint recovery and bounded history admission. Invalid edits, actor collisions and over-limit merges preserve owned state. File saves, network decoding, client offline drafts, selective undo and editor UI remain pending. Dependency pins, source patches and notices retain the existing security policy.

- **Rust caller/CLI continuation**: compatibility 29 adds `cate terminal continue` and a terminal-control API using observed generation/resource/revision-bound preparation. Exact request JSON supports explicit recovery after the resource changes; current authorization is rechecked even for cached receipts and again before native spawn. Continuation now shares startup login readiness with normal shell launch before freezing its environment. Real caller/CLI tests cover control-only preparation, permission revocation, exact recovery, no command rerun and joined stop.

- **Rust command-to-shell continuation**: compatibility 28 explicitly continues a joined command into the frozen configured shell without rerunning it. The existing worker transfers retained parser/history ownership to a fresh terminal/credential only after successful spawn; failed starts preserve the old source, including at eight-screen capacity. Session receipts, stop/removal guards and shared-client retries/recovery retain actual child ownership through cancellation. Ordinary configured shell exit stays exited. Native UI and external caller/CLI continuation remain pending.

- **Rust retained terminal search**: compatibility 27 adds revision-bound literal next/previous search with wraparound across full retained history, including Unicode combining/wide cells and soft wraps. Shared clients validate scoped replies, cancel obsolete searches, reject stale navigation/highlights and turn current matches into copy selections/history offsets. Real PTY tests cover search-to-copy beside file traffic, exact receipts and joined-exit history without restarting a child. Native search controls and highlights remain pending.

- **Rust terminal text copying**: compatibility 26 captures revision-bound linear, rectangular and whole-line selections across retained terminal history into verified scoped bulk transfers. Shared clients validate UTF-8/digests, drain canceled work, release captures and reject stale selections without reconnect replay. Real PTY tests cover history pages, independent file traffic, immutable receipts and joined-exit copying. Wrapped wide-cell endpoints are normalized, and a minimal pinned parser fix preserves Unicode safely in one-column grids. Native clipboard/selection UI and full-history search remain pending.

- **Rust per-view terminal scrollback**: compatibility 25 and CTS2 bind history offsets to screen cursors. Viewport projection leaves the shared PTY grid unchanged; shared clients close/reopen remote feeds under stable local view IDs, coalesce scrolling and reject retired downloads. Eight-view and joined-exit native tests verify independent history reading without restarting a terminal. Scrollbar/selection UI, full-history search and content anchoring during eviction remain pending.

- **Rust shared terminal mouse input**: screen-bound mouse intents support click/drag/motion tracking, legacy/UTF-8/SGR encodings, modifiers and wheel reports. Checked grid coordinates and encoding limits prevent wrapping or retargeting; admitted bytes retain exact queue retry behavior. Alternate-screen scrolling reuses the keyboard encoder. Pure, parser and real PTY tests verify mode selection, received bytes and stale/closed-view refusal; physical pointer adapters and rendered selection/scrollback remain pending.

- **Rust shared terminal input**: UI-free key, text, paste and focus encoding uses authoritative xterm and negotiated Kitty modes. Exact observed screen cursors and live-view checks protect admission; accepted-prefix retries retain the originally encoded bytes. Paste filtering, line-ending normalization and bounded output share the existing terminal input lane. Kitty parser negotiation and mode queries are enabled. Pure and real PTY coverage verifies legacy/Kitty input and closed-view refusal; physical adapters and rendered terminal bindings remain pending.

- **Rust login capture commands and startup**: native compatibility 24 connects private login capture to workspace/caller RPCs and CLI status/capture commands. Exact receipts require current permissions and native spawn reauthorizes the initiating caller. Opt-in standalone startup remains responsive; explicit shell intent waits for capture and can retry an initially untrusted probe after trust grant. Shell receipts and the shared desktop lifecycle carry final summaries without values. Real API/CLI, worker, shared-client and standalone tests cover sequencing and receipt recovery. Settings/capture UI, account discovery and fish/Windows adapters remain pending.

- **Rust owned login capture**: native terminal ownership can capture a framed login environment through bounded nonblocking pipes in the existing trusted process registry. Actual child/pipe completion, cancellation-safe adoption, timeout/overflow cleanup and trust revocation precede private atomic profile merge. Shell mapping seals the environment so exact launch retries stay stable. No service-global environment mutation or captured-value persistence is introduced. The subsequent compatibility 24 integration supplies capture RPC/API/CLI and startup sequencing.

- **Rust configured shell commands**: native compatibility 23 connects frozen shell profiles to workspace/caller RPCs, CLI shell launch and the shared client lifecycle lane. Standalone runtime startup accepts an explicit shell and HOME without ambient account discovery. Current read/control authorization, exact session receipts, bounded recovery and real joined stop remain shared with explicit launch; metadata omits profile arguments/environment. Native API/CLI, desktop connection and actual engine tests cover these paths. Settings/profile mutation, login capture and rendered flows remain pending.

- **Rust injected shell profiles**: native runtime composition can validate and freeze explicit preferred/fallback shell candidates with injected HOME/environment and terminal type. Session-owned shell launches retain existing trust, receipt and cleanup rules. Resolver and real PTY tests verify visible fallback, environment isolation and no automatic launch; shell settings/API, account discovery, login capture and continuation remain pending.

- **Rust caller terminal lifecycle**: native compatibility 22 adds generation-bound preparation, explicit program launch and joined stop through the CLI/API. Existing session-owned receipts survive retries; actual native spawn reauthorizes caller/control policy, and stop distinguishes discard refusal, pending work and real joined exit. Real PTY and Cargo CLI coverage verifies fresh child credentials, policy denial and stale-generation refusal. Shell/login resolution, continuation and rendered lifecycle flows remain pending.

- **Rust caller terminal controls**: native compatibility 21 adds terminal inspection, input and resize through the shared CLI/API catalog. Real session-generation binding, caller-owned retry receipts and native-worker reauthorization protect writes across reconnects and panel replacement. The CLI tracks actual accepted byte prefixes, pins remaining input to the original resource and reports uncertain outcomes. Real PTY and Cargo CLI tests cover Unicode input, resize and independent read/control permissions; launch, stop, shell resolution and rendered terminal flows remain pending.

- **Rust caller panel targeting**: native compatibility 20 adds typed panel inspection and runtime-owned sticky selection, with exact/prefix matching, dock-group and recent-focus resolution, explicit ambiguity and revision-checked retry receipts. The CLI shares argument/output metadata for get/current/target; real PTY and separate-engine tests verify selection across invocations without changing client focus. Resource execution and rendered flows remain pending.

- **Rust caller API and CLI policy**: native compatibility 19 admits PTY callers only to the external API, rechecks live authorization per operation and stores disabled-by-default CLI permissions with durable revision checks and exact retry receipts. `cate panels list` uses shared metadata and real bounded document pages. Real PTY and separate-engine coverage invoke the Cargo CLI with inherited credentials; broader API operations, targeting, settings UI and sharing remain pending.

- **Rust PTY caller credentials**: session-owned PTYs receive fresh opaque tokens and the injected local endpoint, replacing stale native launch values. Native authentication rechecks live session ownership, trust and root state; exit, panel retirement, revocation and shutdown revoke credentials. Tokens stay out of receipts and diagnostics. External caller admission, API permission settings and CLI command dispatch remain pending.

- **Rust client session lifecycle**: discover generation-scoped sessions, launch explicit commands and observe joined stop progress through the shared native connection. Bounded intent/results, cancellation and retry ownership preserve unknown outcomes; reconnect requires explicit recovery of the exact retained operation after fresh scope validation. Native coverage combines real PTY input/screens, shared file traffic and recovered stop proof. Rendered confirmations, shell resolution and CLI credentials remain pending.

- **Rust session lifecycle RPCs**: native compatibility 18 adds generation-scoped terminal session lookup, explicit program launch and stop, with bounded session-owned retry receipts, native-admission rollback and joined exit proof. Real executable coverage verifies launch, Unicode input and screen delivery; shell/CLI credential and UI composition remain pending.

- **Rust terminal panel ownership**: register real terminal sessions in engine boot, reserve document resource changes before acceptance, preserve sessions across layout edits and fence/retire replacements. Explicit native starts survive observer cancellation; restore stays idle and close cleanup follows actual joined work. Remote lifecycle RPCs and terminal UI remain pending.

- **Rust client terminal control**: discover managed terminals and send ordered input/resize on the shared session, with accepted-prefix results, exact retries, bounded backpressure, cancellation, unknown-outcome reporting and no intent replay after reconnect. Real PTY coverage combines control with screen and workspace traffic.

- **Rust terminal control**: native compatibility 17 adds bounded terminal discovery and ordered explicit input/resize, with native-worker retry receipts, accepted-prefix backpressure, trust/root checks and cancellation/reconnect fencing. Client control composition is implemented separately; terminal panel lifecycle and UI remain pending.

- **Rust client screens**: consume verified binary screen feeds on the shared native session, with eight bounded views, fair owned downloads, ACK-after-install, bounded retry timers, close/reconnect cleanup and control-request backpressure. Real PTY integration covers rich state, resize and concurrent workspace traffic; terminal UI remains pending.

- **Rust screen feeds**: native compatibility 16 adds admitted binary screen subscriptions with exact ACK/retry, scoped bulk ownership, bounded viewer memory, close fences and final joined exit. Client feed composition is implemented separately; terminal UI remains pending.

- **Rust binary screens**: add canonical bounded binary screen encoding and codec-aware delta selection, reducing synthetic screen payloads by 91–95% versus JSON while preserving exact native-to-client reconstruction.

- **Rust screen updates**: add bounded portable screen records, atomic client projection and acknowledged scroll/cell deltas, with snapshot fallback and real PTY reconstruction coverage. Admitted terminal streams and UI remain pending.

- **Rust terminal screens**: parse managed PTY output once in the engine, preserve screen state across canceled observations and process exit, answer bounded terminal queries and isolate malformed output. Screen protocol, terminal UI and tokens remain pending.

- **Rust native PTYs**: add trust-gated native PTY starts, bounded nonblocking I/O and explicit resize, with master closure before joined cleanup to avoid macOS exit-drain hangs. Terminal screens, RPCs, tokens and UI remain pending.

- **Rust trusted processes**: serialize registered native starts with trust changes, join directly owned children before revocation acknowledgements, retain active jobs across client disconnects and reap abandoned process leases. Terminal/agent, token and full descendant cleanup integration remain pending.

- **Rust client trust**: resolve explicit workspace trust choices on the shared session, gate workspace readiness, retry busy observations with bounded timers and discard grant intent after conflicts or reconnect.

- **Rust trust decisions**: native compatibility 15 adds durable shared trust choices, compare-and-set updates and observation RPCs, with strict storage and fail-closed status. Registered native child enforcement is implemented separately; broader resource and token integration remain pending.

- **Rust client directories**: browse validated runtime pages on the shared session, with explicit demand, latest-path navigation, bounded retries and reconnect cleanup.

- **Rust directory browsing**: native compatibility 13 adds admitted paginated listings with native names, bounded pages, retry-safe cursors, explicit close and directory-authority checks.

- **Rust client files**: read and verify runtime file captures on the shared document/presence session, with bounded retries, cancellation-safe downloads, ordered release and explicit fresh reads after reconnect.

- **Rust runtime files**: native compatibility 12 adds admitted bounded file reads as immutable bulk resources, with retry IDs, native path encoding and shared document/file connection budgets.

- **Rust file foundation**: add bounded Unix directory-capability reads with symlink confinement, native paths and stale-root checks. Runtime file RPCs remain pending.

- **Rust client presence**: publish and poll presence on the existing document control connection, with shared wire request IDs, retry-safe reports, reconnect cleanup and readiness checks for both projections.

- **Rust workspace presence**: native compatibility 11 adds admitted device/view/activity reports, retry-safe report IDs, bounded replaceable snapshots and disconnect cleanup, composed with document RPCs on the local runtime endpoint.

- **Rust RPC contracts**: generate typed request/reply contracts, method catalogs and dispatch inputs from one declaration list; use them in the document controller and runtime without changing wire compatibility.

- **Rust document reconnect**: native compatibility 10 resumes bounded retained changes from a cached revision, with snapshot fallback after restart or history eviction and atomic client validation before becoming live.

- **Rust rewrite**: native compatibility 9 adds bounded document upload reservation and apply RPCs, including operation-key replay and worker lifetime accounting. The pure client and local session compose uploads with checkpointed operation keys, cancellation-safe transfer progress and ordered resource cleanup.

### Changed

- The Rust desktop draws terminals much faster, so busy terminals cost far less time and battery. An idle app also no longer reads its settings files every second.
- Terminals in the Rust version show output as it arrives: long output no longer crawls and typing shows at once. Terminals you do not see cost much less.
- The Rust version uses less processor time and disk while it sits idle, also with Git and Review panels open.
- Images in a phone chat of the Rust version open large over the chat, to zoom into and drag away. Open on canvas there opens the file in a panel. The computer sends large PNG and JPEG files as small previews, and the whole image only when you open it.
- Switching workspaces in the Rust desktop shows the canvas with all its panels and terminals in the first frame, and loading panels keep their own bar with a spinner only where the content goes.
- Terminals of the Rust version fade in once they have their size, on the desktop and the phone, instead of flashing.
- A click on a file in the tree or in the search results beside an open file now shows it in the same panel in the Rust desktop, after asking about unsaved text.
- Shift with an arrow key moves the canvas in the Rust desktop by 120 points instead of 100, as in Electron.
- Zoom to Fit in the Rust desktop enlarges small panels up to 300%, and Zoom to Selection one panel up to 150%, as in Electron. Without a selection, Zoom to Selection shows every panel.
- The settings search in the Rust desktop finds Shortcuts by the name of an action from every page, and a search for the page itself lists all its rows.
- The canvas zoom buttons, menu items and keys in the Rust desktop add or take 10%, between 30% and 300%, as in Electron. The wheel, a pinch and Zoom to Fit keep to the same limits.
- The trust question in the Rust desktop starts on Don't open and takes the arrow keys, Enter and Escape. Tab bars and the minimap follow the UI scale.
- Closing a canvas, a window or several panels in the Rust desktop asks one question for everything that would be lost, such as "Open work: 1 running program and 1 editor with unsaved edits." Save and Close saves the files first. When a save fails, or when new work started while the question was open, nothing closes and Cate says why.
- Discarding a worktree in the Rust desktop names the running programs and unsaved files of its panels in its one question. Removing the entry of a missing worktree asks only when its panels would lose something.
- Menus in the Rust desktop show the digit that picks a row, while the menu has the keyboard. A submenu has the keys as soon as the pointer opens it, a press on a heading or a button leaves them with the menu, and Tab in a field of a menu goes to its next control instead of closing it.
- The canvas toolbar in the Rust desktop has one button for the select and the hand tool, which shows the tool in use. Its popups get at most 520 points high and scroll, close with their button and while something is dragged out of them, and keep a narrow toolbar open. A question in the worktrees popup stays until it is answered.
- A new panel dragged out of the canvas toolbar of the Rust desktop shows its frame with its title in the place and size it gets, snapped to the grid unless Option is held. Escape, the toolbar and everything beside the canvas take it back.
- Pages in the Rust desktop's Browser scroll and answer more smoothly, and tabs behind others use less memory.
- A tab of the Rust desktop's Browser that went behind before its title came takes the title all the same.
- Pages hear the language of your Mac in the Rust desktop's Browser. A page may use its own cookies inside another page and save several files; every other permission stays refused.
- A page sent to a window of the Rust desktop that is covered or minimized loads there, and a page an agent works on keeps drawing out of sight for two minutes after its last command.
- The Viewport menu of the Rust desktop's Browser has Width and Height for every size, saved with Enter or on leaving the field.
- The custom viewport of the Browser menu and the scrollback setting in the Rust desktop round what is typed to whole numbers.
- With several panels selected in the Rust desktop, the menu of a tab offers "Delete Selection". Closing buttons are muted, and every icon button has a label with its name.
- Everything on the canvas of the Rust desktop scales with its zoom, as in Electron: tabs, titles, icons, borders and shadows of a panel, its content, connections with their ports, and the places offered for a new panel. Text breaks its lines alike at every zoom, and menus and labels keep their size.
- Everything in the Rust desktop that names a checkout uses its label, else its branch, else its folder, also in the Repository view and in paired workspaces.
- A connection starts at a port in the Rust desktop: the focused canvas panel shows one round dot outside the middle of the edge nearest to the pointer, as Electron does. A click on it, or Return with the keyboard on it, lists the panels to connect to, also those in tabs and on other canvases. The icon in every tab bar is gone.

- Dragging from that port in the Rust desktop draws a curve to the pointer, outlines the panel it would connect to and ends at the side facing the source. Dropping on a panel that is already connected moves the line to the sides that face each other now. Escape cancels.

- A connection dropped on empty canvas in the Rust desktop opens a connected panel right there, which asks for its type, as Electron does. The first Undo takes back the connection, the next one the panel.

- Connection lines in the Rust desktop run from edge to edge, scale with the zoom and light up with the panels they join under the pointer. The control in the middle shows only near the pointer: a click removes the connection, a drag bends it. The menu it opened is gone.

- Settings, Canvas of a workspace has the "Panel relations" switch in the Rust desktop. Off, ports, connection lines and "Connect to" are gone; the connections are kept.

- Resting on a control in the Rust desktop shows Cate's own label, the same everywhere: with the key as it is set in Settings, on the side with room, gone on a press, on Escape and while the control's own card or menu is open. Arriving with Tab shows it too.

- The canvas toolbar in the Rust desktop opens its cards while the pointer rests, as Electron does: agents, worktrees, keep awake and screenshots slide out of the bar one at a time, or stand beside the compact bar. A menu or question opened from a card keeps it open.

- The Rust desktop's canvas moves in one motion: revealing a panel, zooming, fitting, the minimap and the placement picker pan and zoom together, a new target bends the running motion, quick zoom and pan steps add up, and a gesture stops it. A new panel is centred at the zoom you have, and a canvas behind another tab opens where it was sent.

- Lists of values in the Rust desktop's settings and the Browser menu are Cate's own menu: the current value is marked and active when the list opens, and arrow keys, Home, End, Enter and 1 to 9 work as in every other menu. The Browser's Viewport choices are a submenu.

- `docs/architecture.md` is short and says only where code belongs in the Rust workspace and which rules always hold. Tests define what Cate does. The other design and status documents are gone; setup, debugging and release steps are in `CONTRIBUTING.md`, and the retained licence texts are in `licenses/`. A test keeps it that way.

### Fixed

- A file that finishes loading in the Rust desktop no longer closes the menu you opened meanwhile.
- The phone app of the Rust version keeps its back button and the swipe back on every screen, shows a new agent's first prompt once, and has the pictures of a chat at once after a restart.
- An agent in the Rust version shows as working while a background command or an agent it started still runs, and you are told once when all of it ended. It works the same for Claude Code, Codex, OpenCode and Pi, and it takes prompts meanwhile.
- A question from a subagent after its agent's turn ended sends a notification in the Rust version.
- An agent in the Rust version that asks several questions, or for several commands at once, keeps showing that it asks until the last one is answered.
- A terminal of the Rust version in use on another device no longer shows in the wrong size before saying so, and one nobody can see is no longer in use there, so another computer or the phone can have it.
- "Compacting" no longer blocks a chat of the Rust version: Claude Code summarizes long conversations ahead of time and never says that it is done.
- Prompts typed in Claude's terminal while it works show in the chat of the Rust version, and Claude going on with a waiting prompt, also after an interrupt, shows as working.
- A command Codex killed on an interrupt no longer shows as running in the background in the Rust version.
- The phone's terminal in the Rust version fills the space down to the keys, without the gap, and fades out there.
- Installing or signing in to an agent in the Rust version runs once at a time for each agent on a computer. Its settings show it from any workspace, with Cancel and a way to its terminal.
- Toggle Keep Awake works with no workspace open in the Rust desktop, and its button no longer loses its state for a moment when you switch workspaces.
- Split panels on a canvas of the Rust desktop show their terminals on two computers at once, like every other canvas panel.
- Resting on another toolbar button in the Rust desktop no longer replaces the Worktrees menu while it asks a question, and its rows are in the order of their paths.
- Discarding a worktree in the Rust desktop always closes its panels. The setting that moved them to the main checkout instead is gone.
- Dismissing a recent screenshot in the Rust desktop no longer opens it as well.
- An Editor that opens while the workspace is busy with other files waits for it instead of showing an error.
- Setting up another computer names a wrong Cate version there instead of a broken transfer.
- Update of a worktree in the Rust desktop takes the base branch as origin has it now and says how many commits it is behind. Fetch works without a remote named origin, and is no error without any remote.
- Review branch in the Rust desktop shows what the current branch would bring into the picked one, as in Electron. Before, it showed the opposite.
- The Worktrees menu of the Rust desktop has one line per worktree, which says the one thing that matters about its work: its pull request and checks, uncommitted files, or what there is to pull, push or publish. Pointing at a line shows its buttons, and its menu starts with the next step. The arrow keys, Enter and digits work, and merged worktrees collapse into one line that cleans them all up.
- "New worktree…" in the Rust desktop is one field over one list: type a name for a new branch, or find a branch or pull request and open it. One that has a worktree already takes you there, and a worktree's menu starts a new one from its branch.
- The Worktrees menu of the Rust desktop fetches from the remote when it opens, at most once a minute, and says when that failed. It can pull the base branch, show a branch's changes in Cate and copy a worktree's path.
- Focusing a worktree on the canvas of the Rust desktop covers the other panels in the canvas color, so nothing shines through them. Moving a panel to another worktree ends the focus.
- New worktrees in the Rust desktop get colours that differ more: green, magenta, blue, yellow, red and cyan come before any bright shade, and a freed colour comes again first.
- Discarding worktrees in the Rust desktop counts the commits that are really lost: a commit on two of them is named when both go, and what a merged pull request holds is not, also when it was squashed.
- A new worktree in the Rust desktop starts from the default branch of origin when no branch is picked, not from what the main checkout shows, and its branch does not follow the one it started from.
- Changes of a linked worktree in the Rust desktop no longer says at times that "Git repository data could not be verified" while a file is staged or another program adds one.
- Merging a worktree in the Rust desktop goes to the base branch, in the checkout that is on it. Before, it went to whatever branch the main checkout showed. If no checkout is on the base, the question says that the main checkout will switch.
- Push and Publish in the Rust desktop send a branch to its own branch on the remote. For a worktree made from a pull request that is the pull request's branch, also in a fork. A branch that only started from another one, such as main, is never pushed there, and a fork that takes no pushes says so.
- Letters typed while a terminal of the Rust desktop returns from its history are no longer lost, also right after its search closes.
- A page with an alert or an invalid form field no longer ends the page host of the Rust desktop's Browser, and page text cannot reach the host's private stream. A page that loads slowly no longer holds up the other pages.
- Pages in the Rust desktop's Browser are laid out in the size Electron gives them and drawn at the display's full resolution. Before, text was tiny on a Retina display, and the Mobile and Desktop sizes were blurred. They keep their layout while the canvas zooms, and their picture while a panel is resized.
- Animations in the Rust desktop's Browser are drawn as fast as the page draws them, instead of 15 times a second.
- A quick drag in a page of the Rust desktop's Browser starts where the button went down.
- The Rust desktop's Browser no longer crashes now and then when it opens the first page.
- A page that changes its own address while it loads, as the checks before many public sites do, no longer loads again and again in the Rust desktop's Browser.
- Browser tabs in the Rust desktop keep their page while others are shown, also while a PDF preview is open. Before, the ninth tab made the first one load again.
- A page of a workspace on another machine in the Rust desktop's Browser can hold 16 connections to that machine over the network instead of 2, so a dev server with live reload no longer waits.
- Markdown previews and pictures fill their pane in the Rust desktop's Files panel again. Before, a Markdown file opened to an empty pane.
- Typing in a detached Editor of the Rust desktop keeps every letter while the main window is empty. Before, the main window's "Open a surface" list took its shortcut letters and opened panels.
- Copy code in a Markdown preview of the Rust desktop says Copied for a moment.
- Undo and Redo in the Rust desktop's Editor go through every step. Before, Redo stopped after one step, and undoing typed text that had been deleted and restored left some of it behind.
- A search result dragged from the Files panel of the Rust desktop onto a terminal pastes its path, and a matching line pastes `path:line`, as in Electron.
- Find in Folder in the menu of the Rust desktop's file tree goes to the tree's own name filter, as in Electron, and no longer switches to the content search.
- A folder opened in the Rust desktop's file tree shows its files also when another folder or a menu is opened before they arrived. Before, it could stay empty.
- Dialogs and questions in the Rust desktop tell macOS that they are modal, so VoiceOver stays inside them. A click beside Settings, Usage, Repository, Share or What's New closes it, as in Electron.
- Keyboard shortcuts and menu items such as Settings… work on the Welcome window of the Rust desktop from the start. Before, a new window ignored them until something in it was clicked.
- A terminal shown from behind another tab in the Rust desktop, such as with Open setup terminal in Settings › Agents, takes the keyboard. Before, typed text went nowhere until the terminal was clicked.
- VoiceOver reads the totals and models in Usage, the state of each agent in Settings › Agents, why Settings › Power cannot read its settings, and that a settings search found nothing in the Rust desktop.
- `cate` commands wait a moment while the Rust runtime is busy with other work. Before, one now and then failed with "API operation unavailable", mostly with several agents at once.
- A click on the tab of a terminal in the Rust desktop keeps the keyboard in that terminal. Before, the next keys went to the canvas until the terminal itself was clicked.

- Backspace and Delete in the title field of a panel in the Rust desktop's sidebar edit the title. Before, they closed the selected workspaces.

- The panels connected to a terminal scroll sideways in its footer in the Rust desktop when they do not fit, with a plain mouse wheel too. Before, their names were cut short to fit.

- Saving, pairing and updating in the Rust desktop no longer fail now and then because another program was starting at that moment.

- A workspace that nobody uses stops after its grace period in the Rust runtime. Before, it could wait the whole period again, several times, when the runtime read its settings at that moment.

- A workspace on another computer that Cate cannot find in the Rust desktop is shown as unavailable. Before, Cate said that its folder was missing. A folder that was moved or deleted still says so.

- Command-Backspace in the Rust desktop closes only the panel you work in. A panel that an arrow key, Shift-click, a marquee or Select All merely selected stays open.

- Auto Layout in the Rust desktop ends with Zoom to Fit, also when no panel moves.

- Reveal in the Rust desktop centres the panel and keeps the zoom. Before, it changed the zoom to fit the panel.

- Resting on New terminal in the Rust desktop's canvas toolbar shows the agents in a menu that arrow keys and Return use too, like Electron's.

- Tab and Shift-Tab stay inside an open overlay in the Rust desktop: Settings, Repository, Usage, the command palette, Save As, the pickers and the tutorial. In an open menu, Tab closes the menu. When an overlay closes, the keyboard goes back to where it was.

- A web page in the Rust desktop gets the keys with Command, Control or Option, Escape, Page Up, Page Down and shifted arrows. Copy, cut, paste and select all work in its text fields, by key and from the Edit menu. Most app shortcuts run only when the page leaves the key alone.

- Fast typing into a slow web page loses no keys in the Rust desktop.

- The zoom keys and the zoom buttons of the Browser menu zoom the page in the Rust desktop. Before, nothing happened. Every press counts, however fast they follow each other.

- In the Rust desktop, text typed quickly or while a program prints all reaches the terminal. Closing one of several windows closes only that one, also while it asks to quit. Moving a terminal that runs a program to another worktree works after you confirm. The Worktrees, Review, Lock and connection buttons show their icons, Escape closes every overlay, and the Files, Review, Repository and worktree menus work by keyboard.

- A new Browser or browser tab in the Rust desktop puts the keyboard in its address field, as in Electron.
- Shortcuts changed in the Rust desktop's Settings work from the start of the app again, not only after the next change.
- With the keyboard in a web page in the Rust desktop, Command-Z no longer undoes a change to the canvas, and the keys for Open Folder, Repository, Close Other Tabs, Parallel Worktrees, Toggle Keep Awake and the canvas toolbar no longer run them, as in Electron.
- Typing on right after Save to restore or Save As in the Rust desktop no longer stops them, and what you typed later stays unsaved. Save As also opens right after typing, and the Editor has the keyboard again once the file is written.

- When the connection drops while you type in the Rust desktop's Editor, it no longer says that the shared draft changed if only you typed. A real change by someone else is still shown.

- Save As in the Rust desktop takes the Editor to the new file, with its tab title and recent file, as in Electron. The original file is as on disk again unless another Editor shows it. What you type meanwhile stays, unsaved, in the new file. Save As also replaces a file that is open in another Editor, unless that has unsaved changes.

- If the runtime or the Rust desktop ends at the moment it stores its very first key, the next start works. Before, a workspace or the app could refuse to start for good.

- If the runtime of the Rust desktop ends while it writes a file, Retry now always decides the save: the file has the saved text, or Retry saves it, or the Editor shows the change from outside. Before, the Editor could stay read-only for good.

- Typing on right after Command-S in the Rust desktop no longer stops the save. The file gets the text as it was at Command-S, and what you typed later stays unsaved.

- Command-S right after typing in the Rust desktop is no longer lost now and then. When a save cannot happen, the Editor says why until you save again.

- Closing a detached window in the Rust desktop asks in that window, not in the main one.

- VoiceOver and other assistive tools on the Mac can find the focused control in Rust desktop windows.

- **Rust PTY exec errors**: retain Rust's private error pipe until exec by marking non-stdio descriptors close-on-exec. Missing and non-executable programs now report spawn failure instead of an apparent successful child. The pinned adapter patch is replay-verified against its original archive.

- **Rust directory close**: native compatibility 14 retires queued listing IDs even when close finds no open cursor, preventing delayed native work from reopening a closed listing.

- **Rust dependency checks**: check licenses and duplicate versions for every advertised artifact target, while keeping advisory and source checks over the full lockfile.

- **Rust protocol JSON**: reject duplicate object members, including escaped names and nested parameter values, before dispatch or document installation. Apply the same check to document uploads and engine metadata.

- **Rust local endpoints**: validate the final native socket address before staging so an overlong publication path cannot be announced as ready.

### Removed

- The form of the Rust desktop that opened a pull request by its link. The pull request list opens them.
- Custom model prices in the Rust desktop's Usage view, as in Electron. Costs come from what the agent recorded, then from public model rates.

- Cursor, Grok and Kiro are no longer detected as agents. They still run as ordinary programs in a terminal, without status, threads, chat, context or prompts from Cate. A terminal with a saved session of one of them comes back as a plain shell. Edits they recorded stay in Review under the agent's id.

## [0.0.1-beta.4] - 2027-01-02

A faster and quieter Cate Beta.

- **Canvas**: moving and zooming the canvas take less work, because the sidebar, the window frame and panels that did not change are no longer drawn again for every step.
- **Open files**: a workspace with many open files no longer keeps the processor busy while nothing happens.
- **Busy terminals**: several terminals with a lot of output need less of the processor.
- **Working agents**: the highlight that runs over the title of a busy panel comes every two and a half seconds and costs far less.
- **Phone**: this version needs the newest Cate Rust from TestFlight. There, opening or answering a notification no longer crashes the app or loses the back button.

## [0.0.1-beta.3] - 2027-01-01

Much faster terminals, a redesigned desktop, and agents that are connected to Cate directly.

- **Faster**: what you type shows at once, long output no longer crawls, and terminals are drawn many times faster. Terminals you do not see and an idle app cost far less.
- **New look**: the desktop was redesigned, with new sizes for terminal and review panels.
- **Agents**: Claude Code, Codex, OpenCode and Pi are connected to Cate while they run, without hooks. Codex no longer asks to approve any, and nothing of Cate's is written into your projects any more. Claude Code has to be 2.1.333 or later.
- **Status and notifications**: working, waiting and done are right also after interrupts, with subagents and with commands in the background. A question is told as a question. With `cate notify` an agent can send you a message, if you allow it in Settings.
- **Prompts**: one sent while Codex opens its session waits for it instead of getting lost.

## [0.0.1-beta.2] - 2026-12-29

A small beta that shows the new updates at work. Nothing else in the app changes.

- **Updates**: Cate Beta 0.0.1-beta.1 finds this version by itself and offers to restart.

## [0.0.1-beta.1] - 2026-12-29

The beta of the Rust rewrite now has its own version numbers, apart from the normal Cate versions. It is still the app "Cate Beta", beside your Cate, and it opens the workspaces of the beta before it.

- **Updates**: Cate Beta now looks for new betas by itself. Move it to the Applications folder, then restart when it says an update is ready.
- **Apple silicon only**: Macs with an Intel processor are no longer supported.
- Download this beta by hand once. The one before it cannot update itself.

## [3.0.0-beta.1] - 2026-12-29

The first beta of the new Cate: the same canvas, panels and agents, rewritten in Rust and without Electron. It is an app of its own, "Cate Beta", for macOS.

- **Beside your Cate.** Cate Beta has its own app, settings and workspaces. The Cate you have stays as it is, and you can use both.
- **The whole canvas**: terminals, files, browsers and reviews, with areas, notes, skills and connections between them.
- **Agents**: Claude Code, Codex, OpenCode and Pi run in terminals, see what you connect to them and can work with panels, pages and each other.
- **Browser**: pages are drawn by Chromium inside the canvas, with tabs, downloads and saved passwords.
- **Reviews and worktrees**: stage, commit, compare and review changes, each branch in a checkout of its own.
- **Other computers**: work in folders on machines you reach over SSH, or pair two computers on the same network.

### Not in this beta yet

- Workspaces start empty: layouts of the other Cate are not taken over. Your project files are the same.
- Cate Beta does not update itself. Download a new beta by hand.
- On Macs with an Intel processor there is no Browser.
- Some videos do not play in the Browser, because H.264 is missing.
- Computers can be paired only on the same network, and the iPhone app follows later.

## [2.1.0-beta.15] - 2026-11-13

This beta reduces the first canvas pan delay after returning from idle and corrects where agent change summaries appear. Compatibility version remains 1.

### Fixed

- **Canvas panning**: keep the wallpaper and grid cached while panning and reduce macOS display scheduling waits after idle. Preserve grid alignment at fractional zoom levels and large canvas offsets. The macOS improvement takes effect after a full app restart.
- **Agent change summaries**: show the changes overlay only on agent execution panels, keeping it off related terminal panels.

## [2.1.0-beta.14] - 2026-11-12

This beta improves native agent conversation tracking in shared workspace runtimes and supplies the runtime support for Cate Mobile 0.1.2. Compatibility version remains 1.

### Fixed

- **Agent conversations**: replace cached messages and tool steps when a CLI clears or switches conversations, including Pi branch changes. Ignore stale conversation reads and late completion events from an abandoned session.
- **iPhone workspace controls**: support confirmed closing of running agent terminals from a canvas, including closing a canvas with active terminals.
- **Mobile chat state**: synchronize conversation generations so the iPhone can reset held prompts, history loading, row caches and scroll state when the selected conversation changes.

### Changed

- **Agent regression checks**: all seven supported CLIs exercise the same native reset and saved-conversation switch contract against local provider fixtures. Reset timing follows the CLI's confirmed native lifecycle signals.

## [iOS 0.1.2 (22)] - 2026-11-12

This update improves closing terminal panels and following agent conversations on iPhone. Compatibility version remains 1.

### Fixed

- **Closing terminal panels**: ask before stopping a running program or agent, and carry the confirmed choice when closing a panel or its canvas.
- **Agent conversations**: replace cached messages, tool steps, row state and scroll history when the workspace runtime reports a cleared or selected conversation, including empty chats and Pi branch changes. Runtime-side conversation detection requires a runtime containing this update; the time of confirmation follows the CLI's native lifecycle signals.

### Changed

- **Agent regression CI**: every supported CLI runs the same native reset and saved-conversation switch contract against local provider fixtures.

## [2.1.0-beta.13] - 2026-11-10

This beta fixes a canvas input scheduling race after idle or backgrounding. Compatibility version remains 1.

### Fixed

- **Canvas panning**: apply the first trackpad movement immediately when a new gesture arrives before an overdue idle timer or animation frame, discarding stale pending movement.

## [2.1.0-beta.12] - 2026-11-09

This beta restores consistent positioning for workspace connection notices. Compatibility version remains 1.

### Fixed

- **Workspace status**: center connection and reconnection notices consistently with runtime update dialogs, while keeping the canvas visible during reconnects.

## [2.1.0-beta.11] - 2026-11-09

This beta reduces canvas rendering work and panel memory use, improves terminal and agent startup, and preserves page and review state while reclaiming resources. Compatibility version remains 1.

### Changed

- **Canvas performance**: reuse browser-surface geometry during gestures, coalesce pan updates, apply the first wheel movement immediately, and stage newly visible panels across frames.
- **Panel memory**: virtualize long review diffs, release offscreen PDF canvases, use binary image data, and bound retained panel view state for undo.
- **Browser lifetime**: discard eligible manual pages after ten minutes hidden while preserving automation, navigation history, edited forms, active media, downloads, and dialogs. Safety checks include nested shadow roots.
- **Terminal and agent startup**: show new agent panels immediately while their process starts, load account details in the background, and return completed one-shot commands to a shell with their screen and working directory retained.
- **Terminal rendering**: match client scrollback to the workspace setting and limit accelerated terminal backing stores.

### Fixed

- **Unsaved buffer cleanup**: serialize snapshot writes and cleanup so saving a file cannot leave a stale recovery snapshot behind.
- **Review text selection**: copying a selection across virtualized diff chunks retains every selected line while scrolling.
- **Editor dragging**: hide the files sidebar while dragging its panel.
- **Browser automation**: resolve focused editors inside nested frames.
- **Canvas interaction**: cancel pending movement when the window loses focus and keep browser surfaces aligned with their panels and overlays.
- **Update feedback**: keep update status messages visible above the application chrome.

## [2.1.0-beta.10] - 2026-11-05

This beta adds canvas wallpapers and simplifies workspace navigation, collaboration, and agent setup. Compatibility version remains 1.

### Added

- **Canvas wallpapers**: choose the bundled 4K Lighthouse and Snowy Pass landscapes in Canvas settings, with accessible wallpaper swatches.

### Changed

- **Workspace navigation**: reopen recent workspaces with retained paired access, arrange workspaces across computers in one sidebar, and explicitly forget entries when no longer needed.
- **Collaboration**: join workspaces inline, see clearer sharing and device access controls, and keep the canvas visible during reconnection with diagnostics under Details.
- **Agent setup**: agents use their CLI's native account and configuration.

### Fixed

- **Runtime updates**: older compatible workspace runtimes update automatically when idle or offer a shared-runtime restart when work or other clients prevent an idle update.

### Removed

- **Custom agent API providers**: removed workspace-managed provider endpoints, API keys, and model selections.

## [2.1.0-beta.9] - 2026-11-04

This beta improves shared browser passwords and restores missing bundled workspace skills. Compatibility version remains 1.

### Added

- **iOS browser passwords**: fill saved workspace logins and confirm saving or updating submitted passwords through the shared runtime.

### Fixed

- **Browser passwords**: reusing an identical saved login on a matching HTTPS subdomain no longer prompts to save a duplicate password on desktop or iOS.
- **Bundled skills**: missing installed skill files are restored when the workspace still requests them, while explicit uninstalls remain respected. Worktree sync warnings explain how to restore missing workspace skills.

## [iOS 0.1.1 (20)] - 2026-11-04

This TestFlight build adds shared workspace passwords to the iOS browser. Compatibility version remains 1.

### Added

- **Browser passwords**: choose a saved workspace login to fill a form on iPhone, and confirm saving or updating a submitted password.

### Changed

- **Password filling** is scoped to the selected page and origin, with stale targets invalidated when navigating or switching tabs.

## [2.1.0-beta.8] - 2026-11-04

This beta separates connection compatibility from release numbers and adds agent provider setup.

### Added

- **Pi agents**: start Pi alongside the other supported agent harnesses.
- **Agent setup**: configure and authenticate agent providers from workspace settings.

### Changed

- **Agent API providers**: configure a provider URL, protocol, API key and models per workspace, then select a provider and model for each supported harness. Native accounts remain available.
- **Desktop and iOS connections** use one shared compatibility version, so compatible releases can connect across app versions. Breaking protocol changes require updating both apps.

### Fixed

- **Browser passwords** fill through the page bridge and support choosing a saved login.
- **Terminal startup and rendering** improve CLI availability and terminal sizing.

### Removed

- **Cate credits**: removed prepaid balances, purchases, spending tokens and desktop/iOS credit installation. Agents connect directly to user-configured providers.

## [iOS 0.1.1 (19)] - 2026-11-04

This build connects to desktop beta.8 using compatibility version 1.

### Changed

- **Workspace connections** compare the shared compatibility version instead of the desktop release number. Future compatible desktop releases no longer require an iOS update.
- **Agent providers** connect directly to workspace-configured providers.

## [iOS 0.1.1 (17)] - 2026-11-03

This build completes privacy disclosures for the iPhone-only App Store submission.

### Added

- **Privacy and support**: device settings include links to the privacy policy and support page.
- **Privacy manifest**: declares device identifiers used for app functionality and the required reasons for local preferences and file metadata access.

### Changed

- **Encryption disclosure**: the app declares its bundled cryptography for App Store Connect's export-compliance questionnaire. France is excluded from the initial release pending the required documentation.

## [iOS 0.1.1 (16)] - 2026-11-03

This build prepares Cate Mobile for an iPhone-only App Store release.

### Changed

- **Device support**: Cate Mobile targets iPhone only; iPad is no longer a supported device family.

## [iOS 0.1.1 (15)] - 2026-11-03

This TestFlight build replaces the agent chat scroller with a native collection view.

### Changed

- **iOS agent chat** uses a native collection view with reusable cells, cached rendered row heights, and a bounded cache of warmed message renderers. New pages are prepared incrementally before insertion; layout updates wait until scrolling stops.
- **iOS replies** resize when text changes instead of continuously growing through a simulated reveal animation.

## [iOS 0.1.1 (14)] - 2026-11-03

This TestFlight build preserves the reading position when loading older agent messages.

### Fixed

- **Chat pagination** keeps the previous message at its measured viewport position while older messages are inserted and lazy rows settle, including the final page.
- **Page boundaries** preserve normal scrolling after loading history; the position keeper releases as soon as scrolling begins.
- **Loading indicator** keeps a fixed height while a page is requested.

## [iOS 0.1.1 (13)] - 2026-11-03

This TestFlight build makes loading older agent messages explicit and removes scroll-stop adjustments.

### Changed

- **Chat history** loads older messages only through the "Load earlier messages" button; scrolling no longer requests pages automatically.

### Fixed

- **Chat scrolling** no longer snaps to the end or switches size-change anchors when a gesture stops, avoiding an extra bottom adjustment caused by lazy row measurements.

## [iOS 0.1.1 (12)] - 2026-11-03

This TestFlight build improves loading and navigating agent chat history.

### Fixed

- **Agent chat** opens at the newest message after history arrives, instead of starting at the top and requesting older pages.
- **History loading** requires an upward gesture and loads at most one page per gesture, with a button to load earlier messages explicitly.
- **Chat performance** defers rendering offscreen messages and avoids repeatedly parsing Markdown during reply animations.

## [iOS 0.1.1 (11)] - 2026-11-03

This TestFlight build improves agent chat scrolling and limits the initial chat history.

### Changed

- **Agent chat** opens with the newest 10 messages and trims older messages as new ones arrive. Scrolling up restores earlier messages in batches of 10 and keeps that history while reading.

### Fixed

- **Chat scrolling** avoids an extra snap after scrolling stops and duplicate scroll adjustments while replies appear.
- **Streaming replies** reveal later text additions smoothly.
- **LaTeX formulas** get their own horizontal scroll area when wider than the chat.

## [iOS 0.1.1 (10)] - 2026-11-03

This TestFlight build adds agent logos to the iOS agent list and restores the Pi logo.

### Added

- **Agent list**: each agent's logo appears alongside its existing status indicator.

### Fixed

- **Pi logo**: bundled the missing iOS artwork so Pi renders wherever agent logos are shown.

## [iOS 0.1.1 (9)] - 2026-11-03

This TestFlight build adds prepaid credit installation to the current iOS app.

### Added

- **Cate credits**: open a credit link or scan its QR code, then choose connected workspaces to share the prepaid balance.
- **Credit installation** reports which workspaces received credits and lets you retry failed installations.

## [iOS 0.1.1 (6)] - 2026-11-02

This TestFlight build is rebuilt from the local Cate 2.1.0-beta.6 checkout.

### Changed

- **Workspaces**: all paired workspaces are available without a subscription in this build.
- **Agent choices** include Pi when supported by the connected runtime.

### Fixed

- **Agent chat** no longer animates existing replies when opening a conversation.

## [2.1.0-beta.7] - 2026-11-02

This beta restores agent conversation history before the first prompt and includes terminal CLI and panel popover fixes merged since beta.6.

### Fixed

- **Codex conversation history** can load before its deferred first lifecycle hook, including after resuming a chat. The runtime identifies the exact process's open transcript and refuses ambiguous matches.
- **Terminal CLI** remains available after a runtime update, with refreshed credentials and a stable launcher for restored terminals.
- **Panel relation popovers** use the shared surface so their controls remain accessible.

## [2.1.0-beta.6] - 2026-10-29

This beta improves browser connectivity and Cate Connect recovery, and updates bundled dependencies.

### Changed

- **Local browser workspaces** use Chromium's native networking, including system proxy settings, DNS and network changes. Remote workspaces continue to route localhost to the runtime's machine through the protected proxy.
- Updated Electron and bundled dependencies.

### Fixed

- **Cate Connect** recovers stalled registrations so workspaces remain reachable.
- **iOS agent chat** no longer animates existing replies as if they were still streaming when opening a conversation.

## [2.1.0-beta.5] - 2026-10-26

### Changed

- **Runtime versions**: the app connects only to workspace runtimes of exactly its own version. An older runtime is updated to the app's version (automatically when idle, otherwise after asking); a newer runtime asks you to update the app. On iOS the workspace shows an update action with progress.
- **PDF preview** shows the whole document as one continuous scroll instead of one page at a time. The page counter follows your scroll, and the arrows jump between pages.
- **iOS agent chat** loads the latest 20 messages and fetches earlier ones as you scroll up.

### Breaking

- Runtimes from 2.1.0-beta.4 and earlier refuse to connect to this version. Stop them once by hand; after that, updates go through the normal flow.

## [2.1.0-beta.4] - 2026-10-25

### Changed

- **Browser control**: an agent working in a browser no longer takes your keyboard focus, so typing in a terminal or editor, in the same workspace or another, stays there and no longer cancels the agent. Scrolling a page an agent is using doesn't cancel it either; clicking or typing in that page still takes over.
- **Browser screenshots** work while the browser is off screen (in another workspace, scrolled off the canvas, or behind another tab). The page is drawn unseen for the call.
- **Dropdowns**: agents see a dropdown's options in snapshots and pick one by its label or value (`cate browser select`), or by clicking the option. They no longer open the system menu.

## [2.1.0-beta.3] - 2026-10-25

### Added

- **iOS**: a workspace's settings have the same "When you close Cate" choice as the desktop, and say when this phone can no longer reach the workspace.

### Changed

- **When you close Cate**: the Runtime settings page is now Availability and asks one question with three choices: finish what's running (with or without terminal commands), always stay available, or stop with Cate. The page shows where the workspace runs and who is connected. On a server, staying available comes first and nothing talks about sleep. When paired devices would lose the workspace once it stops or the computer sleeps, the page says so. A `keepRunningWhile` edited by hand shows as Custom. Network access is set in Share.
- "Stop workspace runtime" is now "Stop workspace".

## [2.1.0-beta.2] - 2026-10-25

### Added

- **`cate agent withdraw`** takes back a queued or failed prompt.
- **Agent attachments**: photos and files are their own field on `cate agent start` and `cate agent send`. Claude Code, Codex, OpenCode and Kiro get them through their submit hook; Cursor and Grok get them typed after the text.
- **`cate browser snapshot <id>`** prints only that element and its subtree, so agents can skip the menus a site repeats on every page.
- **iOS**: links ask before they open, and this device's settings (canvas grid, where links open, saved connection labels) moved to the workspace list.

### Changed

- **Keep running while**: the runtime lifetime setting is now a set of triggers: while agents work, while commands run, while a device is in use (default on) and always. While a picked trigger holds, the runtime keeps running and its machine stays awake. An agent idle at its prompt no longer counts, so an idle agent in a terminal no longer keeps the Mac awake all night, and network access no longer forces the runtime to run forever.
- **The runtime owns sent prompts**: every prompt sent to an agent (queued, sending, failed) lives in the runtime, with one queue per panel, so the CLI, the review panel and the iOS app see the same queue and nothing is typed over a failed prompt.
- A browser page call on the History or Password manager tab now says which page it is and how to switch to a web page.

### Fixed

- The sidebar no longer resets its width, collapses its rows and replays its animation on every workspace switch.
- Browser clicks on links that wrap across lines hit the link instead of empty space, and retry scrolls are instant on pages with smooth scrolling.
- Prompts sent to Cursor no longer lose their Enter.

### Removed

- **`cate notify`** (`cate.ui.notify`) and its `cliNotifyEnabled` setting.

## [2.1.0-beta.1] - 2026-10-17

This beta rebuilds Cate around workspace runtimes. Each open workspace now runs in its own background runtime that holds its state and does all its work: files, git, terminals, agents and the `cate` API. The desktop app is a client of that runtime, other devices can pair and join the same live workspace, workspaces can live on other machines over SSH, and a new iOS app connects to all of them. Agents now run as CLIs in terminals, and T3 Code is gone.

### Added

#### Workspace runtimes

- **One runtime per workspace**: every open workspace is served by its own runtime process on the machine that holds it. Terminals, agents and file watching keep running when the app quits or reloads, and reopening the app reconnects to the same live state.
- **One live workspace for every client**: windows, dock layouts, canvases, panels and relations are a shared document in the runtime. Every connected client sees the same workspace and every change as it happens.
- **Presence**: see who else is connected to a workspace, as avatars on the sidebar's workspace row (and an "Also here" row on iOS).
- **Runtime install progress**: the app installs the runtime for its build on first use and shows the progress instead of hanging silently.
- **Panels open warm**: reopening a panel starts from its last snapshot, so terminals, editors and browsers come back instantly.

#### Pairing and Cate Connect

- **Pair devices**: share a workspace with another device by a pairing code or link from the new Share dialog. Only paired devices can connect, and each one is pinned to its key.
- **Encrypted connections**: every network connection runs inside a Noise handshake with pinned keys. A runtime's network identity is derived from its key, so it cannot be claimed by anyone else.
- **Same network and anywhere**: devices connect directly over the local network (found by mDNS), or through Cate Connect from anywhere, with a TURN relay as a fallback when no direct path works. "Try same network" only shows when nothing else works.
- **Revoking devices**: removing a device, in the app or by editing `pairings.json`, drops its live connections right away.
- **Push notifications** through Cate Connect for paired phones, sealed for each device.

#### Remote machines

- **Machines page**: open folders on SSH hosts (including hosts from `~/.ssh/config`) and WSL distros as workspaces. The runtime is streamed to the machine on first use, with no install script.
- **SSH prompts in the app**: passwords and key passphrases are asked in Cate, and one shared SSH connection per machine serves all of its workspaces.
- **Connection status** for each workspace in the sidebar.

#### iOS app

- A new SwiftUI app for iPhone that connects to your paired runtimes: workspaces, canvases and docks, terminals, editors, browsers, the review panel, worktrees and relations.
- **Agents as chats**: start an agent from an empty chat, pick the agent and the worktree, follow its steps live and send it prompts. New panels and agents go where you are (on the canvas you are looking at, or in the dock).
- Trust prompts, notifications (honoring your notification settings) and keep-awake for the computer running the workspace.

#### Agents

- **`cate agent start`**: starts an agent's CLI in a new terminal panel, in the caller's checkout, an existing worktree or a new one, placed next to the calling panel or where you say. Replaces missions and `cate codingAgent`.
- **`cate agent types`** lists the installed agent CLIs, and **`cate agent interrupt`** stops a panel's turn with the CLI's own key.
- **Agent chats**: each agent's conversation streams live from the runtime, with its steps, on every client. Prompts you send show as pending until the agent takes them.
- **Kiro CLI V3** sessions are read, including replies split over several records.
- A terminal running an agent shows under the agent's name on every client.
- A "Hooks off" chip shows on a panel whose agent has hooks disabled.

#### Usage

- **Usage**: the Usage button is back in the sidebar (⌘⌥U). It shows what Claude Code, Codex, Grok and OpenCode used in the shown workspace, as its runtime totals it (tokens and API-equivalent cost, by day or hour, agent and model), read from the CLIs' own session stores, plus the Claude Code and Codex subscription limits. Kiro records only credits and Cursor no token counts; the overview says so. Custom model prices are a workspace setting.

#### Browser

- **Page dialogs**: `alert`, `confirm` and `prompt` dialogs are visible to automation, and can be accepted, dismissed or answered from the CLI.
- **Frames and keys**: automation reaches into iframes and presses named keys (Enter, Tab, Escape, arrows, Page Up/Down, Home, End and more).
- **Uploads**: upload files to a file input, its label, the button that opens the file chooser, or drop them on a drop area.
- **Console and network logs**: read a page's console messages (all, errors or warnings) and its network requests (only failed ones, or filtered by URL).
- **Saved logins**: fill a sign-in form from a saved login, choosing the account when a site has several.
- Browser automation now runs in the runtime's browser service, and page operations honor the call's timeout and cancel.

#### App

- **Settings split into Device and Workspace tabs**, so it is clear which settings follow the device and which belong to the workspace.
- **Open dialog** with a workspace picker, and a new **What's New** page.
- **Keep awake** button to keep the computer running a workspace awake.
- **`cate serve`** serves a folder as a workspace runtime from the command line.

### Changed

- **Workspaces are closed, not kept as recents**: the sidebar lists the workspaces open on this device across restarts until you close them. Remove from Sidebar and Forget became Close Workspace, the Open picker lost its Recent section, and the welcome page is now two buttons and what is new. Closing a paired workspace also forgets its key and asks first. Declining trust only disconnects a workspace.
- **Menus from the panel types**: the canvas menu, the new-tab menus, the empty window, the canvas toolbar, the command palette, the menu bar and the shortcuts settings are now built from the panel types and actions, so they always agree.
- **Worktrees for more panels**: Files and Diff Review panels can now be created in a worktree from every creation menu, like terminals, and the command palette offers "New <panel> in <worktree>".
- **New Files Panel** is now ⌘N (it replaces the separate New File command). Browser commands moved to the new Panel menu. Custom shortcuts for creating panels are reset.
- **The `cate` CLI** is generated from the API the runtime declares, so its commands, help and arguments always match what the runtime accepts. CLI access is gated per area (read or control) in the workspace settings.
- **Notifications** belong to the workspace rather than to agents: a notification an agent asked for is withdrawn when it starts working again.
- **Terminal links** are detected in the runtime, so every client sees the same links.
- **Lighter agent indicators**: a running agent shows a static indicator instead of an animated title shimmer, and the waiting dot takes its color from the theme.
- **cate-cli skill**: split into a short `SKILL.md` and `references/browser.md` and `references/agents.md`, so agents load the browser and agent guides only when they need them, with a description that says when to use it. Unedited installed copies update themselves.

### Fixed

- Two runtimes could serve the same workspace at once.
- Ops sent right after reopening a workspace were dropped.
- A crashed runtime could rewind the document without anyone noticing.
- Closing a panel or window could drop unsaved edits; the discard answer now travels with the close.
- Undoing a panel close lost its terminal, editor or browser state.
- A record change could switch a dirty editor to another file.
- Opening and saving a file could change its bytes.
- Revoking trust left the workspace's processes running, and the review panel ran git without the trust check.
- Worktrees a crash left half created or half removed.
- A watcher error silently ended file events for every subscriber, and a late watcher echo could overwrite a newer edit.
- Workspace settings stopped updating after a reconnect.
- Closed or failed terminals never ended their agent's state.
- A queued agent prompt could be sent twice after a failed send, and a slash command could wait for a turn that never started.
- The server reaper could kill unrelated processes.
- `daemon.out.log` grew forever.
- Restored browser tabs could point at a dead file URL.
- The review panel ignored a checkout change that arrived while it was busy.
- Hermes history came back empty for some messages on Node 22.
- File tree drops landed in the workspace root instead of the folder under the pointer.
- The machine folder dialog for WSL and SSH opened behind Settings, and could hang on "Checking the Cate runtime there".
- A withdrawn SSH prompt could leave its typed answer for the next prompt.
- A wrong pairing proof no longer burns every pairing code at once; codes are burned after five wrong proofs.
- Network listeners only accept private addresses, and unpaired connections are limited in size, time and number.

### Removed

- **T3 Code**: the T3 Code chat panel, its provider settings, usage overview and conversation menu are gone, and the runtime no longer bundles the T3 harness. Agents run as CLIs in terminals: `cate agent start` lost `--runner`, `--instance` and `--model`, and `cate agent` JSON output no longer has a `runner` field.
- **Missions** and `cate codingAgent.*`, replaced by `cate agent start`.
- **Recent workspaces**, replaced by the list of open workspaces.
- **Hermes**: Cate no longer integrates Hermes Agent. Hermes 0.22 runs every chat in one shared background process per profile, so its hooks can no longer tell which terminal a session belongs to. Hermes still runs in a terminal as a plain program, without status, edit tracking, context or session restore.

### Security

- Dependency updates for open Dependabot alerts (simple-git 4, hono, dompurify, proxy-addr, @modelcontextprotocol/sdk and others).

## [2.0.5] - 2026-09-30

This patch release adds `cate agent read` and an Open in browser button for HTML files, connects T3 panels before the first prompt, and fixes many panel, browser and agent issues.

### Added

- **Open in browser**: open local HTML files from the editor in a new or existing browser panel.
- **`cate agent read`**: read an agent panel's conversation from the Cate CLI (replaces `cate agent inspect`).
- **Per-panel state**: Files tree expansion and selection, Git review expansion, Agent changes history mode and browser zoom now persist per panel.

### Changed

- **T3 panels**: connected before the first prompt, with activity reaching every window without a mounted T3 page.
- **Agent hooks**: hook specs own interrupt handling, edit capture and session stores; an agent counts as open from launch.

### Fixed

- **T3 Connect**: start correctly in packaged builds.
- **T3 prompts**: a quick second send to a thread no longer starts a second turn, and a crashed harness is no longer restarted by its activity stream.
- **Provider sign-in**: works for Claude, OpenCode and custom setups.
- **Hermes**: read multimodal messages on Node 22.
- **Editor**: the dirty dot shows in the tab and no longer sticks in titles saved by older builds; discard can't apply after a move or close.
- **Browser**: zoom survives navigation and background tabs keep their url, title and favicon current.
- **Terminals**: stale PTY spawns are killed, cross-window drops and live detaches keep the panel as it was at release, and closed terminals release their resources.
- **Canvas**: a closed relation menu no longer blocks panning; blurry chat text in embedded T3 panels is fixed.
- **Agent notifications**: no false agent-ready notifications during approval review.

## [2.0.4] - 2026-09-26

This patch release adds T3 remote access setup, improves browser and agent controls, and fixes interrupted browser actions.

### Added

- **T3 Connect setup**: configure remote access for local Cate workspaces.
- **Browser panel CLI**: create browser panels directly from the Cate CLI.
- **Keep awake controls**: choose a timed duration and see the remaining time on the canvas.

### Changed

- **Jev browser control**: remove the Jev mode and its settings.

### Fixed

- **Browser takeover**: stop stale controller actions after direct user input, including navigation and downloads.
- **Agent hooks**: keep Codex hooks bound to Cate terminals and run Windows hook commands through Git Bash.
- **Electron setup**: detect and repair incomplete Electron installations during development setup.

## [2.0.3] - 2026-09-22

This patch release adds Hermes CLI integration and browser controls, improves browser automation, and fixes browser tab and Markdown preview interactions.

### Added

- **Hermes CLI**: use Hermes as an integrated coding agent, with profile-aware session restoration, lifecycle status, context delivery, and edit tracking.
- **Jev browser automation**: control browser tabs through `cate browser jev` using an OpenRouter API key saved in Settings.
- **Browser viewport controls**: adjust the browser viewport from the browser menu.
- **macOS browser registration**: select Cate as the default browser and open external web links in visible panels, including during startup and session restoration.
- **Optional macOS passkeys**: add native passkey integration for builds with Apple's approved browser entitlement and provisioning profile.

### Changed

- **Skills catalog**: refresh the available skills index.

### Fixed

- **Markdown previews**: keep code-copy buttons and scrollbar dragging responsive across focus changes, including code blocks inside lists and quotes; show accurate clipboard feedback.
- **Browser tabs**: restore single-click closing of new tabs and preserve start-page focus and content when switching or closing tabs.
- **Browser screenshots**: wait for navigation to settle before capturing screenshots.
- **Password autofill**: improve browser password autofill behavior.
- **macOS update compatibility**: preserve the existing `com.cate.app` bundle ID while registering HTTP and HTTPS links. The incompatible 2.0.3-beta.1 release remains withdrawn.

## [2.0.3-beta.1] - 2026-09-21 (withdrawn)

This beta enables macOS to recognize Cate as a web browser and opens links from other apps in Cate. It prepares the app for Apple's browser passkey entitlement review; website passkey support still requires Apple's approval and the native integration.

### Added

- **macOS browser registration**: advertise HTTP and HTTPS support so Cate can be selected as the default browser.
- **External web links**: open incoming links in visible browser panels, including links received while Cate is starting or restoring a session.

### Changed

- **Withdrawn identity change**: this beta changed the macOS bundle ID to `com.0ai.cate`, which was incompatible with existing automatic updates. It is no longer offered. The replacement retains `com.cate.app`.

## [2.0.2] - 2026-09-16

This release lets connected agents work with editor files, adds Mermaid diagrams to Markdown previews, and improves browser feedback, file previews, and worktree cleanup.

### Added

- **Connected editors**: share linked text editors with terminal and T3 agents through working files. Untitled editors receive persistent drafts, local edits sync automatically, and pending edits are saved before prompt submission.
- **Markdown diagrams**: render Mermaid code blocks in editor Markdown previews.

### Changed

- **Browser-agent cursor**: animate the layered cursor in response to browser activity.

### Fixed

- **File previews**: refresh rendered previews when a file changes outside Cate.
- **Worktree cleanup**: allow discarding a worktree whose folder is already missing.

## [2.0.1] - 2026-09-14

This patch release improves panel placement and browser-agent cursor styling while fixing blank rows in the files sidebar.

### Changed

- **Panel placement**: align newly placed panels exactly with nearby edges and use more compact spacing.
- **Browser-agent cursor**: refresh the automation cursor with rounded, layered styling.

### Fixed

- **Files sidebar scrolling**: prevent blank rows from appearing while scrolling through files.

## [2.0.0] - 2026-09-13

Cate 2.0 refreshes the canvas workspace, brings repository and agent workflows together, and makes panels, sessions, remote workspaces, and embedded surfaces more reliable. This stable release includes the improvements from the 2.0 beta series.

### Added

- **Panel relationships**: connect panels from the canvas, choose how related context is shared with agents, and preserve those connections across sessions, docking, and panel transfers.
- **Repository overview and branch maintenance**: browse Source Control and Pull Requests in a shared application overlay, refresh repository state, and clean up branches while keeping checkout-specific changes and commit drafts.
- **Screenshot and usage history**: inspect agent usage, revisit recent screenshots, and annotate captures with freehand marks or comment callouts.
- **Browser downloads**: download page assets through browser automation and review them from the browser panel.
- **Dock split controls**: maximize individual splits, reveal newly created splits, and keep overflowing layouts usable with minimum panel sizes and scrolling.

### Changed

- **Refreshed workspace interface**: updated icons, panel styling, settings navigation, workspace controls, application menus, and distinct worktree colors.
- **Editor navigation and previews**: Files and Search now live inside editor panels, with unified image, PDF, and DOCX previews and content-based format detection.
- **Canvas and dock workflows**: refined multi-node dragging, nested canvases, resizing, tab presentation, panel connections, linked-panel placement, and dock layout continuity.
- **Remote and browser workflows**: streamlined remote workspace startup and restoration while keeping browser surfaces aligned and available to background automation.
- **Agent reviews**: unified agent change tracking and embedded T3 review flows, scoped change indicators to the active review, and improved user-facing errors.

### Fixed

- **Editor and panel transfers**: preserve unsaved content and search state across windows, validate saves against disk changes, recover interrupted handoffs, and restore linked panels to valid placements.
- **Session persistence**: strengthen autosave, shutdown acknowledgements, external JSON reloads, and local recovery for remote workspaces and detached windows.
- **Canvas and browser responsiveness**: reduce off-screen and compositor work, keep webviews and agent surfaces aligned during canvas navigation, and correct display-scale territory placement.
- **Agent reliability**: prevent provider process leaks, keep agents running through approved commands, preserve review comments, and improve conversation recovery and status reporting.
- **Application and platform reliability**: restore keep-awake behavior and macOS signing, improve Linux runtime compatibility, and correct update feedback, settings reset, and repository controls.

### Removed

- **Saved layouts**: removed the saved-layout feature.
- **Standalone repository panels**: Source Control and Pull Requests now use the repository overview; obsolete saved panel records are pruned and commit drafts migrate to the overview.

## [2.0.0-beta.3] - 2026-09-12

This beta adds visual relationships between panels and new branch maintenance controls while improving docked panels, embedded agents, and canvas alignment.

### Added

- **Panel relationships**: connect panels from the canvas, choose how related context is shared with agents, and preserve those connections across sessions and panel transfers.
- **Branch maintenance**: refresh branch state and clean up branches from Source Control, with runtime and CLI support for the underlying repository operations.

### Changed

- **Docked panel continuity**: preserve panel DOM state while changing dock layouts so embedded surfaces remain mounted through layout transitions.

### Fixed

- **Embedded T3 reliability**: prevent provider process leaks, keep agent surfaces aligned during canvas movement, and render glass-surface text crisply.
- **Canvas and repository polish**: keep worktree territories aligned when moving between displays and correct the Changes icon alignment.

## [2.0.0-beta.2] - 2026-09-11

This beta sharpens canvas, screenshot, file-preview, and dock workflows while improving responsiveness and agent reliability.

### Added

- **Screenshot viewer and annotation**: open recent screenshots in a full-screen viewer, navigate and zoom between captures, and add freehand marks or comment callouts before saving.
- **Browser downloads**: download page assets through browser automation and review them from the browser panel.
- **Performance coverage**: exercise startup, panel creation, canvas scaling, workspace transitions, and worktree territories with dedicated performance scenarios.

### Changed

- **File previews**: open images, PDFs, and DOCX files through a unified editor-panel preview with content-based format detection.
- **Canvas and dock presentation**: refine multi-node dragging, nested canvas behavior, resize handles, split sizing, tab presentation, and overflow rules.
- **Workspace appearance**: assign distinct colors to synced worktrees and simplify canvas, repository, file navigation, and settings controls.

### Fixed

- **Canvas responsiveness**: reduce compositor work and avoid rendering off-screen nodes and worktree territories during canvas navigation.
- **Browser alignment**: keep embedded webviews aligned while panning and improve background automation lifecycle behavior.
- **Agent workflows**: keep agents running through approved commands, derive terminal-agent identity from hooks, and preserve review comments.
- **Application controls**: restore the keep-awake bridge, center update feedback, and require confirmation before restoring default settings.

## [2.0.0-beta.1] - 2026-09-09

The first Cate 2.0 beta refreshes the application interface, brings repository navigation into a shared overview, and improves panel, workspace, and session reliability.

### Added

- **Repository overview**: browse Source Control and Pull Requests in a shared application overlay, with checkout-specific changes and commit drafts.
- **Usage and screenshot history**: inspect agent usage and revisit recent screenshots, with draggable screenshots available from the canvas action bar.
- **Split controls**: maximize individual dock splits and reveal newly created splits, with minimum panel sizes and scrolling for overflowing layouts.

### Changed

- **Refreshed interface**: updated icons, panel corners, settings navigation, workspace controls, and application menus.
- **Editor navigation**: Files and Search now live inside editor panels, sharing panel navigation and lifecycle behavior.
- **Remote connections**: streamlined remote connection settings and workspace startup, restoration, and lifecycle handling.
- **Browser automation**: redesigned browser control and reduced agent observation overhead, with more focused snapshots of visible interactive targets.
- **Agent reviews**: unified agent change tracking and embedded T3 review flows.

### Fixed

- **Editor and panel transfers**: preserve unsaved content and search state when moving panels between windows, validate saves against disk changes, and recover interrupted handoffs.
- **Session persistence**: strengthen autosave, shutdown acknowledgements, external JSON reloads, and remote workspace recovery.
- **Skill management**: make skill installation rollback and saved-library persistence more reliable across platforms.
- **Browser and panel interaction**: improve browser alignment and workspace transitions, keyboard navigation from focused content, overlays, and file dragging from unfocused webviews.
- **Agent connections and status**: recover T3 panels after backend exits, reduce loading and polling overhead, and correct awaiting-input and terminal approval status.
- **Terminal and keep-awake behavior**: validate terminal working directories against the calling workspace and keep the display awake while the coffee toggle is enabled.

### Removed

- **Saved layouts**: removed the saved-layout feature.
- **Standalone repository panels**: Source Control and Pull Requests use the repository overview; obsolete saved panel records are pruned and commit drafts migrate to the overview.

## [1.7.0] - 2026-09-06

Cate 1.7 brings T3 conversations into the canvas, adds multi-file change reviews, and makes browser and agent panels more seamless across focus, tabs, and workspaces. This stable release includes the improvements from the 1.6.1 beta series.

### Added

- **T3 chat panels**: use the bundled T3 chat interface with native provider settings, authentication, custom models, and separate provider accounts. Start or resume conversations from the canvas action bar or a panel's conversation selector.
- **Multi-file Diff Review**: inspect working-tree, staged, unstaged, commit, and branch changes in one panel, with unified or split diffs, file filtering, image previews, and exportable local review notes.
- **Review-time Git actions**: stage, unstage, discard, commit, push, and open pull requests from eligible reviews across local, SSH, and WSL workspaces.
- **Terminal-agent orchestration**: use Cate CLI to create, inspect, message, review, and manage visible coding-agent workers, including nested workers and isolated worktrees, with separate read and control permissions.
- **Kiro CLI support**: detect and orchestrate Kiro alongside the other supported terminal coding agents, including follow-ups and session resume.
- **Keep awake**: prevent automatic system sleep while Cate is running with a session-only canvas control shared across windows.
- **Browser password saving**: save or update submitted credentials after explicit confirmation, or add credentials manually in the password manager.
- **Panel shortcuts and skill sources**: rename focused panels with a customizable shortcut, copy absolute or workspace-relative paths from tab menus, and browse additional popular skill repositories.

### Changed

- **T3 follows Cate's theme**: chat backgrounds, composer, text, controls, and status colors update live with built-in and custom themes, preserving the conversation and unsent draft.
- **Persistent browser panels**: browser panels and automation share the same live webview, preserving page state across workspace changes and keeping background automation available.
- **Worktree-aware surfaces**: panel actions, reviews, and workspace surfaces use the selected checkout's context, including detached-window workflows.
- **Provider settings**: advanced configuration uses collapsible sections with clearer provider selection and settings feedback.

### Fixed

- **T3 focus and tab switching**: focusing a canvas panel no longer reloads its conversation, and switching from a docked T3 tab to Canvas hides the guest correctly while preserving its state.
- **T3 conversation lifecycle**: fresh chats no longer return to an existing conversation; selected chats survive restart, inactive sibling panels do not steal keyboard focus, and stale loading work cannot reveal the next conversation prematurely.
- **Embedded content failures**: iframe navigation and load errors no longer reload or replace the whole T3 conversation.
- **Canvas interactions**: placement and target controls preserve focus and selection; file-drop indicators stay within the target panel's stacking and clipping context. Maximizing respects spacing, and locked panels retain their geometry.
- **Browser alignment**: webviews stay synchronized during pan, zoom, resize, focus, and workspace transitions, with correct clipping and pointer targeting.
- **Remote workspaces and terminals**: disconnected terminals recover their PTYs, mapped and UNC network paths are handled consistently, and existing files can open in clean untitled editors without duplicate panels.
- **Worktree and review paths**: managed skills mirror only into real linked worktrees, and reviews work when a workspace is nested inside a repository.
- **Provider configuration and agent status**: multiline launch arguments and symlinked secret storage save correctly, with improved CLI lifecycle hooks, follow-ups, and title synchronization.
- **Platform compatibility**: macOS signing and entitlements are restored, and Linux terminal dependencies support older glibc versions.

### Removed

- **Third-party extensions**: removed the extension catalog, settings, panels, installation, and server runtime. Obsolete extension panels are discarded from saved layouts; Cate CLI control and existing T3 credentials and conversations are preserved.
- **Placement debugging overlay**: removed its development-only visualization, keyboard toggle, and trace collection.

## [1.6.1-beta.6] - 2026-09-05

This beta brings T3 conversations into Cate, improves worktree-aware panels and reviews, and removes the third-party extension system.

### Added

- **T3 chat panels**: use the bundled T3 chat interface with native provider settings, authentication, custom models, and separate provider accounts.
- **Conversation switching**: start or resume chats from the canvas action bar or the compact selector beside a panel's worktree selector.
- **Keep awake**: prevent automatic system sleep while Cate is running with a session-only canvas control shared across windows.
- **Browser password saving**: save or update submitted credentials after explicit native confirmation, or add credentials manually in the password manager.
- **More skill sources**: browse additional popular skill repositories from Cate's skill catalog.

### Changed

- **Worktree-aware surfaces**: panel actions and workspace surfaces use the selected checkout's context.
- **Unified reviews**: review panels share panel targeting and support detached-window workflows.
- **Live browser automation**: browser panels and automation use the same persistent webview, keeping agent actions visible in the user's tab.
- **Provider settings**: advanced configuration is grouped into collapsible sections, with clearer provider selection and settings feedback.

### Fixed

- **macOS packaging**: restored the signing entitlements required to build Apple silicon and Intel releases, and fixed app signing to reuse the imported certificate keychain.
- **Fresh T3 conversations**: starting a new chat no longer returns to the existing conversation; switching and restart preserve the selected chat.
- **Provider configuration**: multiline launch arguments use T3's expected format, and secret settings save correctly through symlinked storage paths.
- **Panel geometry**: maximizing canvas panels respects spacing, and locked panels retain their geometry during drag and resize actions.
- **Browser transitions**: active browser guests remain synchronized when changing panels.
- **Agent status and titles**: improved CLI hook lifecycle handling and native title synchronization.
- **Linux runtime compatibility**: native terminal dependencies are built for older glibc versions.

### Removed

- **Third-party extensions**: removed the extension catalog, settings, panels, installation, and server runtime. Obsolete extension panels are discarded from saved layouts; Cate CLI control and existing T3 credentials and conversations are preserved.
- **Placement debugging overlay**: removed its development-only visualization, keyboard toggle, and trace collection.

## [1.6.1-beta.5] - 2026-09-03

This beta adds a unified review workflow for changes across entire commits, branches, and working trees.

### Added

- **Multi-file Diff Review panel**: inspect every changed file and its individual diff together for uncommitted, unstaged, staged, commit, and merge-base branch comparisons.
- **Focused review workflows**: launch reviews from Source Control or the canvas, jump directly to a selected file, switch between unified and split layouts, filter files, preview image changes, and add exportable local file or line notes.
- **Review-time Git actions**: stage, unstage, or discard files and commit, push, or open a pull request directly from eligible reviews across local, SSH, and WSL workspaces.

### Fixed

- **Nested workspace comparisons**: Diff Review resolves repository-root paths correctly when the open workspace is inside a repository subdirectory.

## [1.6.1-beta.4] - 2026-08-30

This beta keeps browser panels visually synchronized during canvas navigation.

### Fixed

- **Browser pan and zoom synchronization**: persistent webviews now update their position and scale continuously while the canvas pans or zooms, instead of snapping into place only after the gesture ends.

## [1.6.1-beta.3] - 2026-08-29

This beta expands terminal-agent support and sharpens everyday panel, remote-workspace, and browser workflows.

### Added

- **Kiro CLI support**: Kiro joins the supported terminal coding agents with detection, mission orchestration, follow-ups, exact session resume, workspace skills, lifecycle hooks, and interruption recovery.
- **Focused panel actions**: rename the focused panel with a customizable shortcut, and copy absolute or workspace-relative file paths directly from dock and canvas tab context menus.

### Fixed

- **Remote terminal recovery**: terminals whose runtime disconnects no longer keep stale PTY mappings and are recreated after the runtime reconnects.
- **Local and remote file opening**: clean untitled editors can open an existing workspace file directly without creating a duplicate panel.
- **Worktree skill mirroring**: managed skills are synchronized only for real linked worktrees, not ordinary workspace subdirectories.
- **Browser compatibility and stacking**: browser pages no longer advertise WebDriver automation, and persistent webviews respect canvas clipping, sidebars, panel z-order, and pointer targeting.

## [1.6.1-beta.2] - 2026-08-19

This beta makes browser panels faster and more reliable across canvas, focus, and workspace changes.

### Changed

- **Persistent webview rendering**: browser panels now use connected Electron webviews instead of native browser views, preserving page state while panels move between active and background workspaces.

### Fixed

- **Background browser automation**: browser commands keep working while a panel is unfocused or its workspace is inactive, with faster and more reliable target binding.
- **Browser sizing and overlays**: browser surfaces track panel resize, canvas pan, and zoom correctly so content and automation overlays stay aligned.
- **Workspace state retention**: switching away and back no longer reloads browser pages or clears live form state.

## [1.6.1-beta.1] - 2026-08-13

This beta opens Cate's coding-agent orchestration to terminal-based agents, improves agent follow-ups, and hardens Windows workspace paths.

### Added

- **Recursive agent orchestration through Cate CLI**: terminal agents can create, inspect, message, wait for, review, apply, keep, discard, and stop visible coding-agent workers, including nested workers and isolated worktrees.
- **Agent CLI permissions**: Settings now exposes separate read and control permissions for coding-agent orchestration.

### Changed

- **Shared orchestration contract**: Cate Agent now uses the public Cate CLI workflow instead of a private orchestration tool, so built-in and terminal-based agents manage the same workers.
- **OpenCode follow-ups**: running OpenCode workers can receive additional instructions through the shared agent workflow.
- **Updated skills and document support**: refreshed the bundled skills index and updated PDF and YAML dependencies.

### Fixed

- **Windows network-drive workspaces**: mapped and UNC paths are normalized and validated consistently when opening workspaces and saving sessions.

## [1.6.0] - 2026-08-07

Cate 1.6 brings agent mission orchestration, native browser automation, safer remote workspaces, and a more reliable terminal and agent experience.

### Added

- **Agent mission orchestration**: Cate Agent can plan work, delegate tasks to coding agents in isolated worktrees, monitor them in the background, review results, and clean up completed missions.
- **Agent-ready browser controls and credential profiles**: automation can inspect and operate native browser panels, manage tabs and dialogs, capture screenshots, and use saved credentials without exposing secrets to page scripts.
- **Flexible agent workspaces**: unified chats can move between the sidebar and panels, multiple custom AI providers are supported, and workspace commands are available from the command palette.

### Changed

- **Native browser foundation**: browser panels now use native views and a consolidated agent-browser command surface with stronger authorization and panel targeting.
- **Remote workspace transport**: remote connections use the system OpenSSH client for better compatibility with existing SSH configuration and authentication.
- **Safer, clearer automation**: Cate CLI permissions are split by capability, workspace trust protects repo-controlled layouts, and worktree-aware setup keeps agent configuration consistent across checkouts.

### Fixed

- **Agent startup and recovery**: stopped or failed Cate Agent sessions can be recreated cleanly, restored sessions retain their lifecycle state, Windows hooks launch reliably, and obsolete managed subagent installs no longer cause duplicate-tool failures.
- **Terminal rendering and sizing**: new terminals receive their real dimensions, split panes retain focus, and zoom or display-density changes no longer leave unstable glyph sizing or rendering artifacts.
- **Workspace and canvas reliability**: remote paths are validated, worktree failures roll back cleanly, moved panels survive canvas closure, and interrupted gestures no longer leave canvas input stuck.

## [1.6.0-beta.3] - 2026-07-26

This beta sharpens browser automation, workspace navigation, remote safety, and agent status reporting.

### Added

- **Browser automation controls**: agents and the Cate CLI can inspect pages, manage tabs, enter trusted input, evaluate scripts, read console output, handle dialogs, and capture screenshots through a smaller, clearer command surface.
- **Workspace navigation commands**: the command palette can switch directly between workspaces, backed by repaired workspace keyboard shortcuts.

### Changed

- **Clearer Cate CLI workflows**: the command set and skill guidance now focus on the supported browser, terminal, file, and panel workflows.
- **More reliable agent status**: running and waiting states now follow the coding-agent lifecycle more consistently.

### Fixed

- **Remote workspace path validation**: relative remote paths are rejected before they can resolve against an unintended directory.

## [1.6.0-beta.2] - 2026-07-25

Browser panels gain agent-ready controls and secure credential profiles.

### Added

- **Browser control API**: automation can navigate, inspect, click, type, and capture browser panels without relying on page-specific integrations.
- **Credential profiles**: saved browser credentials can be imported, selected, filled, and cleared through the host UI without exposing secrets to page scripts.

### Fixed

- **Portable browser storage**: SQLite-backed browser history and credential features load only on supported targets, preventing startup failures elsewhere.

## [1.6.0-beta.1] - 2026-07-24

Major agent, workspace, terminal, and security improvements for the 1.6 beta cycle.

### Added

- **Unified Cate Agent chats**: chats are workspace-owned, can be shared between sidebar and panel hosts, and survive moving between views.
- **Multiple custom AI providers**: configure and choose more than one OpenAI-compatible provider.
- **Worktree-aware agent setup**: agent configuration and hooks work consistently from the main checkout and linked worktrees.

### Changed

- **Safer workspace trust**: untrusted repositories cannot restore or autosave repo-controlled layouts until the user explicitly trusts them.
- **Themeable wallpaper scrim**: themes can control the contrast layer above canvas backgrounds.

### Fixed

- **Terminal rendering and focus**: split terminals keep focus, and GPU rendering artifacts recover without manual resizing.
- **Worktree actions**: failures are surfaced cleanly and closing a canvas preserves panels that were moved elsewhere.
- **Canvas gestures**: input no longer remains stuck when a gesture target unmounts.

## [1.5.3] - 2026-07-21

### Added

- **Browsable extension catalog**: extensions can be explored by category, searched, and paged instead of appearing as one flat list.

### Changed

- **Shared Cate Agent pickers**: the composer now reuses the standard model and worktree pickers for consistent selection behavior.

## [1.5.2] - 2026-07-21

Agent automation release centered on durable hook-driven status, explicit CLI permissions, extension URL mode, and cross-platform release reliability.

### Added

- **Unified agent hooks**: supported coding agents report lifecycle, permission, and needs-input events through one hook system, with state surviving app restarts.
- **Cate CLI permission matrix**: read and control capabilities can be granted independently, with a dedicated terminal command group and per-feature settings.
- **URL-mode extensions**: extension panels can load a declared URL and still participate in off-screen culling.
- **Grok support and centralized agent registry**: Grok joins the supported agents, with shared metadata and detection policy.

### Changed

- **Non-disruptive Cate automation**: CLI-driven actions avoid stealing focus or disturbing the active workspace.
- **Detached window chrome**: detached-window controls share the dock tab-bar row for a more compact layout.

### Fixed

- **Cross-platform release builds**: deterministic installs and a Windows runtime fix unblock builds with newer Visual Studio toolchains.

## [1.5.1] - 2026-07-15

### Fixed

- **Workspace and input hardening**: workspace transitions, gesture cleanup, and related input edge cases are more defensive.

## [1.5.0] - 2026-07-15

Stable release of the 1.4 beta cycle, introducing the redesigned Cate Agent, extension platform, agent-facing Cate CLI, and major shell/navigation updates.

### Fixed

- **macOS fullscreen sidebar**: the traffic-light inset collapses correctly when the left sidebar enters fullscreen.

## [1.4.0-beta.6] - 2026-07-15

### Fixed

- **Focus retention**: panels and dialogs keep keyboard focus through common click, drag, and overlay transitions.
- **Canvas and docking polish**: corrected split rendering, tab-drop previews, sidebar chrome, and window-close quit guards.
- **Agent model compatibility**: provider catalog changes no longer break the available-model list.

### Changed

- **Editor and terminal overlays**: the Markdown toggle floats over the editor, while terminal search no longer collides with the worktree chip.

## [1.4.0-beta.5] - 2026-07-14

### Added

- **Three-state sidebar rail**: the left rail returns with collapsed, compact, and expanded states plus drag-and-drop between rails.
- **Responsive canvas toolbar**: the toolbar collapses into a corner control when space is tight.
- **Workspace navigation shortcuts**: next/previous workspace bindings are customizable.

### Fixed

- **Persistent browser tabs**: webview-backed tabs stay mounted when switching, avoiding unwanted page reloads.
- **Detached macOS windows**: detached windows regain their header bar and controls.

## [1.4.0-beta.4] - 2026-07-14

### Changed

- **Application chrome redesign**: window chrome, browser tabs, sidebars, and theme integration were reworked as one cohesive shell update.

## [1.4.0-beta.3] - 2026-07-13

### Added

- **Cate Agent sidebar home**: dedicated composer, chat tabs, navigation rail, and merge-target controls.
- **Agent-oriented Cate CLI**: the host API and CLI surface were reshaped around safe panel, terminal, browser, and workspace automation and enabled by default.
- **Structured verifier results**: Cate Agent checks report individual verdicts instead of a single opaque outcome.

### Changed

- **Consolidated application state**: legacy migrations and duplicated application systems were removed.

### Fixed

- **Canvas undo**: undo restores deleted panels rather than leaving ghost nodes.
- **Terminal GPU rendering**: glyph-atlas desynchronization and process-wide WebGL context overflow are contained.
- **macOS notarization**: native pi-agent addons are signed before packaging.

## [1.4.0-beta.2] - 2026-07-08

### Changed

- **Cate Agent chat motion**: the chat window now morphs cleanly into and out of the toolbar button with consolidated loading states.
- **Observer chat front door**: observer sessions can be selected and opened through the same chat surface.

## [1.4.0-beta.1] - 2026-07-07

First public beta of the toolbar-driven Cate Agent and extension platform.

### Added

- **Always-on Cate Agent**: workspace chat can observe work, launch parallel attempts, control terminals, manage worktrees, and resume jobs through a toolbar-anchored interface.
- **Extension system**: isolated, server-backed extension panels with permissions, storage, file-drop support, catalog provisioning, and agent conversation APIs.
- **Agent-facing browser and CLI control**: terminal agents and extensions can drive browser panels and scoped `cate` command groups.
- **Multi-repository Source Control**: repositories nested below a workspace root are discovered independently.
- **Worktree-aware navigation**: sidebars and the minimap group or color panels by worktree.

### Fixed

- **Terminal renderer exhaustion**: WebGL contexts are budgeted process-wide and fall back to the DOM renderer instead of producing blank terminals.
- **Canvas recovery**: corrupt saved geometry is ignored, selection/focus is unified, and group dragging remains stable.
- **Windows path handling**: allowed roots use native real paths so extension and workspace operations work across platforms.

## [1.3.2] - 2026-06-24

### Added

- **Grow-to-fill placement**: recommended panel placement can expand into available canvas space.

### Fixed

- **Worktree restore authority**: the saved worktree tag determines a panel's working directory after reload.

## [1.3.2-beta.2] - 2026-06-21

### Added

- **GPU text rasterization toggle**: users can disable GPU text rasterization when a driver or display setup renders text poorly.

### Fixed

- **Runtime startup**: the packaged runtime includes the complete file-watcher dependency closure and retries failed local starts.
- **Staged updates**: the updater stops rechecking once an update is downloaded, preserving the ready-to-install state.

## [1.3.2-beta.1] - 2026-06-21

### Added

- **Unified browser experience**: browser panels gain history, bookmarks, tabs, settings, and a start page.
- **OSC 52 clipboard support**: terminal applications can write to the system clipboard through OSC 52.
- **Worktree panel cleanup**: worktree removal and symlink creation clean up associated panels and metadata.

### Changed

- **Native recursive file watching**: workspace watching moved to a pooled native watcher to avoid descriptor exhaustion on large projects.
- **Canonical canvas selection**: focus, single selection, and group selection share one state model.

### Fixed

- **Terminal worktree restore**: restored terminals return to their worktree working directory.
- **Updater prompts**: downloaded-update prompts appear once per version rather than every polling interval.
- **Agent worktree switching**: a running agent moves with its selected worktree.

## [1.3.1] - 2026-06-15

Stability and editor release with hardened persistence, external-file conflict handling, refined shortcuts, and runtime packaging improvements.

### Added

- **External file-change handling**: editor panels detect disk changes and offer explicit reload/keep resolutions.
- **Editor customization**: configurable editor font family and copy buttons on Markdown code blocks.
- **Sidebar workspace controls**: expand or collapse all workspaces from the sidebar header.

### Changed

- **Runtime naming**: the remote companion was renamed and packaged consistently as the Cate runtime.
- **Telemetry notice**: packaged builds use informational always-on telemetry with a one-time census for existing installs.

### Fixed

- **JSON state reliability**: atomic writes retry transient Windows rename failures, and session restore tolerates damaged state.
- **Terminal redraw stability**: phantom resizes no longer duplicate full-screen TUI frames.
- **Hidden-file synchronization**: hidden files remain watched and resync when reopened.
- **Intel macOS runtime**: macOS packages include the x64 runtime built on the supported Intel runner.

## [1.3.0] - 2026-06-09

### Added

- **Multi-node canvas selection**: marquee-select multiple panels, drag them as a group, and close the selection in one action.

## [1.2.7] - 2026-06-09

### Fixed

- **Terminals keep their exact look across windows and restarts**: a terminal dragged into its own window — or reopened on the next launch — now restores its full buffer with colors and styling intact (not a plain grey dump), resizes to the new window so commands like `ls` use the right width, and prompts a full-screen program (Claude Code, vim, htop) to redraw its whole frame instead of showing a half-drawn one until you resize the window by hand.
- **No accidental duplicate workspaces**: opening a folder that's already open in another tab now focuses that tab instead of creating a second one that fought it over the same saved state.

## [1.2.6] - 2026-06-09

Bug-fix release for terminals detached into their own window.

### Fixed

- **Detached terminals no longer render blank or grey**: the GPU renderer now rebuilds and repaints once the new window is actually shown, instead of staying empty until the next output.
- **Detached terminal scrollback keeps its formatting**: replayed history is written with proper line breaks, so multi-column output (like `ls`) lines up again instead of cascading down the screen.

## [1.2.5] - 2026-06-09

### Changed

- **Modular main process and renderer state**: sessions, terminals, panel windows, the app store, and IPC bridge were split into focused modules.
- **Cross-window panels**: detached panel rows show live agent state, provider branding, ports, and worktree accents while keeping scrollback synchronized.

### Added

- **In-app update-ready modal**: downloaded updates offer restart-now or install-on-quit actions inside Cate.

## [1.2.5-beta.4] - 2026-06-08

Release-candidate rebuild of beta.3 with no additional user-facing changes.

## [1.2.5-beta.3] - 2026-06-08

### Fixed

- **Reliable update archives**: differential downloads are disabled to avoid partially assembled macOS bundles.
- **Lean native unpacking**: packaged native dependencies are limited to the required runtime floor.

## [1.2.5-beta.2] - 2026-06-08

### Fixed

- **Install-loop recovery**: repeated failed update installs now reach the manual-download fallback instead of resetting their retry counter forever.
- **Release availability**: macOS releases no longer wait on the end-to-end suite.

## [1.2.5-beta.1] - 2026-06-08

### Added

- **Self-healing updater diagnostics**: failed installs are persisted, retried, and eventually routed to a clear manual fallback, with a development update harness for verification.
- **Worktree identity on panels**: panel overlays expose the active worktree and apply its accent color.

### Fixed

- **Remote SSH parsing**: invalid key parser results no longer crash the connection flow.
- **Windows/Linux menu access**: frameless windows regain an accessible title-bar menu.
- **Canvas typing stability**: typing to the end of a line no longer shifts the canvas and exposes a background gap.
- **Agent setup errors**: missing pi-agent directories are not mislabeled as permission failures.

## [1.2.4] - 2026-06-08

### Added

- **Remote SSH key workflow**: choose a private key with a native picker, validate its format, and get clearer disconnect logging.

### Changed

- **Curated skills catalog**: catalog sources require descriptions, duplicate rows are removed, and GitHub source links stay visible.
- **Command palette navigation**: keyboard navigation and action routing are unified across commands and overview panels.

## [1.2.3] - 2026-06-07

### Added

- **Cross-agent skills manager**: discover and manage reusable skills for supported agents.
- **Multi-canvas sessions**: project sessions can persist and restore more than one canvas.

## [1.2.2] - 2026-06-07

### Added

- **Custom Windows/Linux chrome**: frameless windows receive native-feeling window controls and a consistent themed title bar.
- **Themed placement picker**: placement previews and worktree colors follow the active theme.

### Changed

- **Stock updater path**: the custom updater UI was replaced with electron-updater's reliable install-on-quit flow and macOS recovery handling.

### Fixed

- **Saved layouts**: layouts apply to the active canvas rather than a stale/default canvas.
- **Window and terminal titles**: display names derive from folder names instead of full filesystem paths.
- **Dock tab sizing**: tab titles remain readable when no worktree pill is present.

## [1.2.1] - 2026-06-06

### Changed

- **Theme-aware agent surfaces**: agent UI colors track the active theme.
- **Snap-preview dragging**: drag previews show the eventual grid-snapped placement.

### Fixed

- **Update restart flow**: installing an update relaunches Cate, and the update affordance remains visible with an empty right sidebar.

## [1.2.0] - 2026-06-06

### Added

- **Parallel-worktree toolbar**: create and manage worktrees directly from a canvas toolbar menu.
- **Friendly application errors**: common failures are translated into actionable messages.

### Changed

- **Simpler canvas model**: canvas regions were removed in favor of shared modal and placement primitives.
- **Spatial territories**: worktree territory outlines were slimmed down for a quieter canvas.

### Fixed

- **Cross-zoom dragging**: dock-to-canvas drag previews scale correctly for the destination canvas.

## [1.2.0-beta.1] - 2026-06-06

First beta of spatial worktrees and the hand-editable JSON persistence model.

### Added

- **Spatial worktree territories**: worktrees appear as live, colored canvas territories with tab pills and session persistence.
- **Hand-editable application state**: Cate settings and UI state moved to readable JSON files with consolidated provider preferences.
- **Hillside wallpaper**: a built-in canvas background joins custom background images.
- **Worktree-aware minimap**: terminals running agents display the agent icon.

### Changed

- **Single-source panel state**: panel, dock, canvas, and window records were consolidated to reduce conflicting state.
- **Cate Agent naming**: the former Pi Agent UI was renamed and its tooltips and shortcuts were cleaned up.
- **Sidebar layout**: the sidebar pushes dock content instead of overlaying it.
- **Update location**: update status moved to the right sidebar.

### Fixed

- **Panel creation shortcuts**: creation shortcuts work even when focus is outside the canvas.
- **Spatial selection and panning**: territory shapes, panning locks, and active-row behavior were refined.

## [1.1.1-beta.8] - 2026-06-05

### Fixed

- **macOS signing identity lookup**: the release keychain is added to the search list before codesigning.

## [1.1.1-beta.7] - 2026-06-05

### Fixed

- **macOS runtime notarization**: native companion binaries are signed before the app is notarized.

## [1.1.1-beta.6] - 2026-06-05

### Fixed

- **Release version consistency**: companion and pi-agent versions are synchronized before the application build begins.

## [1.1.1-beta.5] - 2026-06-05

### Fixed

- **Portable Windows packaging**: archive paths work across drive letters, duplicate native builds are avoided, and unsupported Intel macOS packaging was temporarily removed.

## [1.1.1-beta.4] - 2026-06-04

### Fixed

- **Windows archive naming**: release tarballs are created from a basename in their source directory rather than an absolute Windows path.

## [1.1.1-beta.3] - 2026-06-04

### Fixed

- **Windows tar invocation**: release archives use local-path mode so drive-letter paths are not parsed as remote hosts.

## [1.1.1-beta.2] - 2026-06-04

### Fixed

- **Windows binary staging**: packaged Node and ripgrep binaries are copied across filesystems instead of relying on a rename that can fail with `EXDEV`.

## [1.1.1-beta.1] - 2026-06-04

Large production-readiness beta introducing remote workspaces, saved layouts, content search, beta updates, and broad navigation polish.

### Added

- **Remote SSH and WSL workspaces**: connect to projects outside the local machine through the packaged runtime.
- **Saved layouts**: save and apply layouts from a dedicated dialog, empty-canvas picker, sidebar action, or native menu.
- **Content search view**: VS Code-style workspace search with keyboard navigation.
- **Keyboard canvas navigation**: move between panels and pan the canvas without reaching for the mouse.
- **Per-browser proxy**: each browser panel can use its own HTTP proxy.
- **Editable settings file**: open `settings.json`, edit it by hand, and see supported changes reload live.
- **Beta update channel and canvas backgrounds**: opt into prereleases and choose a theme-aware canvas image.

### Changed

- **Themed macOS title bar**: macOS consistently uses Cate's title bar instead of a separate native-tabs mode.
- **Searchable settings**: settings use sidebar navigation, search, fixed sizing, and scroll-spy highlighting.

### Fixed

- **Notification focus**: clicking an OS notification reliably brings its Cate window forward.
- **Command palette results**: file-name matches no longer starve content-search results.
- **Shortcut routing**: commands target the active canvas store, including new-file and VS Code/browser parity bindings.
- **Foreground terminal close protection**: closing a terminal with a running foreground process asks for confirmation.

## [1.1.1] - 2026-06-01

Polish release: grid snapping on the canvas, steadier sidebar and window handling, a big batch of new editor themes, and opt-in usage analytics for agent messages.

### Added

- **Snap to grid**: windows snap to a grid as you drag them on the canvas, so they line up cleanly without manual nudging. (#165)
- **Sidebar memory and tab menu**: the sidebar remembers its tab order and the active workspace, and a right-click menu lets you rename or close a tab. (#225, #193)
- **Custom OpenAI-compatible endpoint**: point the agent at your own provider through a configurable endpoint. (#203)
- **Theme-aware window chrome**: native window chrome follows the active theme, with a new Dark Cold default. (#190)
- **Git decorations in the file tree**: VS Code-style status colors so you can read a file's git state at a glance. (#205)
- **More terminal controls**: a text-contrast setting and an Option-as-Meta toggle for macOS keyboards. (#206, #192)
- **New themes**: Clay Light and Clay Dark, plus Visual Studio Light and Dark, the One Dark Pro family, and One Light. (#210, #196)
- **One .cate gitignore**: a single `.cate/.gitignore` now covers session, agent, and worktree files. (#218)
- **Usage analytics for agent messages**: anonymous, opt-in tracking of how many messages are sent to agents. It records only the message kind, its length, and whether images were attached, never the message text, and you can turn it off in settings. (#244)

### Changed

- **Markdown preview follows the theme**: the preview now matches whichever theme is active. (#208)
- **Lighter idle cost**: idle terminals use less CPU and per-frame canvas culling is cheaper. (#201)
- **Shared window focus helper**: window restore and focus logic now lives in one place. (#230)
- **Removed legacy canvas panels**: dropped the obsolete git, file explorer, and project list canvas panels. (#226)

### Fixed

- **Deferred workspace activation**: activating a deferred workspace no longer wipes the canvas, and browser logins persist across sessions. (#220, #235)
- **Chat scroll position**: the agent chat keeps its place across refocus, with a new scroll-to-bottom button. (#233)
- **Shared-project reload loop**: two copies of Cate open on the same project no longer loop on reload. (#229)
- **Empty file tree on new workspaces**: the explorer retries its initial load, and nested folders refresh to match disk. (#212, #219)
- **Popover position and selectable replies**: chat input popovers stay correctly placed at any zoom, and chat replies can be selected. (#199, #189)
- **Terminal scroll and file drop**: the terminal keeps its scroll position across dock-tab switches, and external file drops insert a path again. (#202, #200)
- **Hand tool**: the Hand tool is fully inert, showing a grab cursor without firing clicks. (#207)
- **Sidebar polish**: header alignment, multi-select and delete, and scrollbar fixes. (#242)
- **Packaged builds**: the gh CLI resolves through the shell environment, and the subagent extension ships in packaged builds. (#198, #197)
- **Running-title shimmer**: stays white over worktree colors. (#234)

## [1.1.0] - 2026-05-29

Feature release: unified theming, a redesigned parallel-work flow, clickable terminal links, and configurable file exclusions.

### Added

- **Unified theming**: a single data-driven theme system covering app chrome, the terminal ANSI palette, and Monaco editor syntax tokens, alongside canvas tools, spatial navigation, and command palette polish. (#174)
- **Configurable file exclusions**: a new **File Explorer** settings section lets you edit the list of folder/file names hidden from the file explorer, file search, and change watching. The list persists across sessions, applies to every project, and updates open explorers live without a relaunch. Includes a "Restore defaults" action. (#155)
- **Redesigned parallel work**: a reworked tab, drag-to-canvas, PR support, and worktrees stored in `.cate`. (#182)
- **Open file paths from the terminal**: Cmd+Click a file path in the terminal to open it in the editor. (#180)
- **Clickable terminal links**: links in the terminal are now clickable, with a dialog to choose where to open them. (#178)
- **Close tab on middle-click**: middle-clicking a tab closes it. (#176)
- **Reload workspace from disk**: the `.cate` skill can configure the IDE, with a reload-from-disk action. (#170)
- **Per-workspace pi agent config**: pi agent configuration is scoped per workspace, with accordion provider settings. (#168)
- **Terminal scroll-speed setting**: a new setting controls xterm scroll sensitivity. (#185)

### Changed

- **Trimmed default file exclusions**: `dist` and `build` are no longer hidden by default. They are common names for hand-written source and config, and the previous exact-name match could silently hide files you wanted to see. The remaining defaults are unchanged: `.git`, `.DS_Store`, `.Trash`, `node_modules`, `__pycache__`, `.npm`, `.cache`, `.build`, `.swiftpm`, `DerivedData`, `Pods`. (#155)
- **UI polish**: squared top-level and nested cards, de-blued and softened pane glow, and calmer active-tab and terminal highlights. (#181, #179)
- **Performance tooling**: added a profiler and stress harness, and fixed zoom re-renders and terminal log I/O. (#173)

### Fixed

- **Markdown preview reset**: switching files now resets the markdown preview. (#186)
- **macOS line-editing chords**: line-editing chords are now delivered to the shell. (#177)
- **Split-terminal divider**: the divider no longer jumps on resize. (#171)
- **Terminal scroll under resize strips**: terminal scroll and scrollbar keep working under resize strips. (#160)
- **Drag and drop**: fixed canvas/workspace drag and drop and the empty-workspace note blink. (#166)
- **Terminal CPU usage**: cut sustained CPU and WindowServer usage from terminals. (#161)
- **Parallel-work title tint**: tint the title text rather than the icon. (#169)

## [1.0.4] - 2026-05-28

Patch release focused on agent process detection, parallel-work ergonomics, and a critical packaging fix for extension installs.

### Added

- **Broader agent detection**: the terminal now recognizes more coding agents as running, including Antigravity CLI, Forge Code, and node-script based agents (detected via `ps -o args`), in addition to the existing set.
- **Agent-aware terminal tabs**: terminal tabs running an agent show a dedicated icon and title, plus an awaiting-input dot when the agent is waiting on you.
- **Choose any base branch for worktrees**: when creating a new worktree for parallel work, you can now select any branch as the base instead of being limited to the default.
- **Project-local workspace state**: workspace layout is now stored in a `.cate/` directory inside the project, so canvas state travels with the repository.
- **Rename any panel from the tab menu**: the tab context menu gains a Rename action that works for all panel types, including panels in detached dock windows.
- **Unified accent palette**: workspaces and canvas regions now share a single consistent accent color palette.
- **Multilingual README**: added French, Simplified Chinese, and German translations of the README.

### Changed

- **Search folded into the command palette**: `Cmd+Shift+F` search is consolidated into the `Cmd+K` palette, giving one entry point for find and commands.
- **More reliable agent running state**: the agent's running indicator is now derived from PTY output streaming and the agent's own spinner, rather than brittle process heuristics, so it reflects activity more accurately.
- **Docs**: noted the deprecation of the Gemini CLI in favor of Antigravity.

### Fixed

- **Extension install crash in the packaged app**: installing an extension no longer fails with `ERR_MODULE_NOT_FOUND` (e.g. `cross-spawn`). The pi coding agent's full dependency tree is now unpacked from the asar so its modules resolve on disk regardless of npm's hoisting layout. (#150)
- **New Terminal worktree submenu**: the submenu now reflects the live git worktree list instead of a stale snapshot. (#145)
- **Forgiving resize hitbox**: floating panels are easier to grab and resize from their edges. (#147)
- **Dismissed terminal URLs stay dismissed**: URLs you dismiss from a terminal are no longer re-queued for confirmation. (#138)
- **Parallel tool-call shimmer**: all parallel agent tool calls now shimmer during the loading gap, not just the first. (#133)
- **Ctrl+C in terminal on Windows/Linux**: copies the selected text when there is a selection instead of always sending SIGINT. (#125)
- **Tab bar cursors**: clearer cursor feedback on the canvas-node tab bar. (#120)
- **Drag release tracking**: the window blur listener is bound in the bubble phase so drags end cleanly when focus leaves the window. (#119)

## [1.0.3] - 2026-05-26

Patch release with Save-As for untitled editors, agent panel visual polish, and session persistence fixes.

### Added

- **Save-As for untitled editor buffers** — `Cmd+S` on a scratch editor opens a native Save-As dialog; subsequent saves reuse the chosen path. The close-confirm dialog's "Save" button also triggers Save-As for untitled buffers, and cancelling the picker keeps the panel open.
- **Per-window file grants** — files saved via Save-As outside the workspace are granted persistent read/write access scoped per window, surviving app restarts without widening the sandbox.

### Changed

- **Agent chat thread polish** — loading states with shimmer animation, smooth auto-scroll, and fade-in transitions for new messages.
- **Agent user message styling** — softer bubble background and text contrast for user messages; removed hover color override on thinking blocks.

### Fixed

- **Agent node session persistence** — agent panels now persist and restore correctly across app restarts.
- **Close-confirm dialog detail** — shows the on-disk path for a single dirty file, or a "Save will prompt for a location" hint for untitled buffers.
- **Save routing** — `Cmd+S` routes to the editor that most recently held Monaco text focus, not whichever editor passes `hasTextFocus()` at the key event.
- **Detached window Save-As sync** — Save-As in dock or panel windows syncs the new file path back to main for session persistence.

## [1.0.2] - 2026-05-26

Patch release with agent panel UI polish and minimap improvements.

### Added

- **Minimap click-to-focus** — clicking a node in the minimap now focuses and centers it on the canvas.
- **Browser panel local file support** — `file://` URLs and absolute local paths are now supported in browser panels.

### Changed

- **Agent chat thread redesign** — tool cards use a cleaner inline layout: bash commands show as compact single-line entries, diffs render with line numbers and colored add/remove backgrounds, and running tools pulse instead of showing spinner icons.
- **Inline retry indicator** — connection retry status moved from a banner above the editor into the chat thread with attempt count, delay, and an abort button.
- **Simplified chat sidebar** — removed background-session open/close controls from chat rows for a cleaner list.
- **Popover focus fix** — popovers inside canvas nodes (thinking level, model picker, stats) now lazily resolve their portal target instead of caching a stale DOM ref, fixing cases where popovers opened but couldn't receive clicks.

### Fixed

- **Auto-update download retry** — failed downloads now retry automatically and skip the dialog for patch updates.
- **README** — updated feature descriptions to cover agent panel, document panels, and current feature set; resolved leftover merge conflict markers.

## [1.0.1] - 2026-05-25

Patch release with new panel types, cross-platform fixes, and UI polish.

### Added

- **Document rendering panel** — new panel type for viewing PDF files (via pdf.js), DOCX files (via mammoth), and images natively on the canvas. File type is detected from magic bytes rather than relying solely on extensions.
- **Markdown preview in editor** — markdown files now show a Preview/Source toggle (top-right corner) that switches between Monaco editing and a rendered view using react-markdown with GFM support. The editor stays mounted while hidden so switching back is instant.
- **Themed titlebar drag strip on macOS** — when native tabs are off (now the default), a themed 28 px strip renders above the canvas with traffic-light alignment, collapsing automatically in native fullscreen.
- **Post-update dialog redesign** — shown on first launch (not just updates) with Product Hunt embed, GitHub star count, and newsletter links.

### Fixed

- **Ctrl+V paste in terminal panels on Windows/Linux** — xterm.js was encoding a literal `^V` (0x16) to the PTY instead of pasting. The custom key handler now yields to the browser's native paste event for the Ctrl+V chord on non-macOS.
- **Windows agent launch crash (spawn node ENOENT)** — pi's shell-less `spawn("node", ...)` couldn't find a `.cmd` wrapper on Windows. The shim now creates a real `node.exe` hardlink to the Electron binary.
- **Windows node shim without Developer Mode** — replaced symlink-based shim with a lightweight `node.cmd` batch wrapper that doesn't require admin/Developer Mode privileges.
- **OAuth flows blocked in webview** — Google and other providers block embedded webview sign-in. OAuth navigations now open in the system browser via `shell.openExternal`.
- **Closing a canvas node leaked its panels** — child terminals/editors/browsers stayed registered and running after the parent node was closed. `handleClose` now calls `closePanel` for every child before removing the node.
- **macOS microphone entitlement** — added `com.apple.security.device.audio-input` entitlement and `NSMicrophoneUsageDescription` so child processes (e.g. Claude Code voice input) can access CoreAudio.
- **Creating files/folders in an empty explorer folder** — the inline name-entry input was gated behind a non-empty tree; now renders when `rootCreating` is active.
- **CI build OOM** — set `NODE_OPTIONS --max-old-space-size` in the release workflow to prevent electron-vite bundling from running out of memory.

## [1.0.0] - 2026-05-24

First major release. Stabilises the agent panel, introduces semantic color tokens, and polishes the auto-updater.

### Changed

- **Semantic agent color tokens** — replaced hardcoded violet Tailwind classes with `agent` and `agent-light` color tokens defined in one place.
- **Agent panel polish** — automatic retry for marketplace fetch (cold connections often timeout on first attempt), increased timeout from 5 s to 8 s, and replaced native `<select>` for default model with the searchable picker used in the chat header.

### Fixed

- **Auto-update download fallback** — when electron-updater's initial check errors (e.g. provider mismatch), the fallback now broadcasts `available` instead of `manual`, so clicking Update attempts a native download first and only falls back to the release page if that fails.

## [0.4.13] - 2026-05-24

### Fixed

- **Native update retry first**: a failed update check now attempts electron-updater's native download path before offering a manual installer.

## [0.4.12] - 2026-05-24

### Added

- **Unified command palette (Cmd+K)** — merged the panel switcher (Cmd+E) into a single Cmd+K overlay that shows open panels, project files, and commands in the default view. Cmd+E removed.

### Fixed

- **Pi binary resolution in marketplace** — resolve directly to `cli.js` instead of `.bin` symlink which doesn't survive asar unpacking.

## [0.4.11] - 2026-05-23

### Fixed

- **Agent child process module resolution** — use Electron's binary with `ELECTRON_RUN_AS_NODE=1` to spawn the pi agent child process, leveraging Electron's built-in asar support so transitive deps (like undici) resolve from inside the archive without unpacking.

## [0.4.10] - 2026-05-23

### Fixed

- **Agent asar (attempt 3)** — disable asar entirely to fix child process module resolution failures in production builds.

## [0.4.9] - 2026-05-23

### Fixed

- **Agent asar (attempt 2)** — unpack all `node_modules` from asar for child process spawning.

## [0.4.8] - 2026-05-23

### Fixed

- **Agent asar (attempt 1)** — unpack `pi-coding-agent` from asar for production builds.

## [0.4.7] - 2026-05-23

Version bump only — no functional changes beyond agent panel fixes already shipped in the v0.4.6 cycle.

## [0.4.6] - 2026-05-23

Major feature release: in-app AI agent, git worktrees, canvas detach, and analytics.

### Added

- **Pi agent panel** — in-app AI agent powered by `@earendil-works/pi-agent-core` with OAuth auth flow (Claude, ChatGPT, Copilot), provider management, marketplace for extensions, chat thread UI, plan-mode install flow, per-chat model restore on resume, and a collapsible model picker grouped by provider.
- **First-class git worktrees** — new "Parallel Work" sidebar tab promoting git worktrees from a hidden primitive to a user-friendly concept. Per-worktree color identity, status badges (dirty/ahead/behind), actions to open terminal/agent, merge back, or delete. Canvas nodes show a worktree color pill in the title bar; terminal/agent icons tinted by worktree in sidebar and tabs.
- **Update analytics** — track update button clicks and feedback dismissals.

### Changed

- **Minimap redesign** — animated pill that expands in-place instead of the popover+button pattern. The `showMinimap` setting removed; the button is always visible.
- **Panel-type registry** — centralised per-type metadata so adding a new panel type is a two-touch change instead of editing a dozen switch statements. Net −239 LOC.
- **Workspace multi-select** — shift-click multi-select in the workspace list with bulk-delete via context menu.

### Fixed

- **Canvas detach preserves children** — detaching a canvas panel to its own window now transfers child panel states and canvas state (nodes, regions, viewport, zoom), so children render correctly instead of as generic stubs.
- **Canvas-on-canvas blocked** — dropping a canvas onto another canvas is now refused at three layers (data, commit, and receive) to prevent broken nested interaction.
- **Detached windows apply theme + settings** — `DockWindowShell` and `PanelWindowShell` now hydrate settings and subscribe to appearance mode changes.
- **Agent OAuth flows** — `shell.openExternal` fires on auth/device-code events; auth URL stays visible above the paste-code form instead of being clobbered.
- **Browser panel stability** — stabilise webview `src` to prevent re-navigation on re-render; ignore `about:blank` transient navigations; drop teardown `loadURL` that was clobbering session-restore URLs.
- **Dock tab bar padding in detached canvas nodes** — nested mini-dock tab bars no longer inherit the 78 px traffic-light reservation.

## [0.4.5] - 2026-05-21

Refactoring release: unified drag system, simplified surface area, and codebase cleanup.

### Changed

- **Unified drag/drop runtime** — new `src/renderer/drag/` module replacing `useNodeDrag`, `useDockDrag`, `CanvasDropZone`, `DragGhost`, `DropZoneOverlay`, and `dropExecution`. Cross-window aware with full unit and scenario test coverage. `DockTabStack` split from 889 lines into focused units (`DockTabBar`, `DockTabContextMenu`, `useDockTabActions`, `useDockTabDrag`).
- **OS-only notifications** — replaced in-app notification/toast system with native OS notifications; sidebar status simplified to running pulse + awaiting-input ring.
- **Terminal URL handling** — replaced auto-opening terminal URLs with a per-terminal inline prompt; setting becomes `off` | `auto` | `prompt` (default `prompt`).
- **Canvas grid** — removed grid snapping and line-grid style; grid is now a fixed-spacing decorative dot pattern.

### Removed

- **Canvas annotations and freehand drawings** — removed the annotation, drawing, and connection-wire feature set along with image-add IPC.
- **Sidebar file explorer** — removed the explorer sidebar toggle.
- **Bundled MCP registry** and `aiAssistEnabled` setting.
- **Unused IPC/preload surface** — `http:fetch`, `shell:which`, `session:clear`, `app:getPath`, `dialog:saveFile`, crash report save, and others.
- **Website and docs directories** — removed the separate marketing site and out-of-date design specs.
- **Dead code** — `bun.lock`, `animation.ts`, custom `ContextMenu.tsx`, `.claude/` artifacts.

## [0.4.4] - 2026-05-19

### Changed

- **Canvas drop zone overhaul** — accepts drops anywhere on the canvas (no pill gate); reserves a 60 px outer strip for dock indicators. Ghost preview matches the dropped node's real size. Source node hidden during drag.
- **Spring-load** — maximised canvas nodes un-maximise 200 ms into a drag so the canvas underneath becomes a drop target. Canvas tabs spring-activate at 250 ms.
- **Tab title resolution** — falls back to a fresh `appStore` read and panel-type label, so tabs no longer render as generic "Panel". Mini-dock layouts sweep orphan panel IDs.

### Fixed

- **Update & restart** — `quitAndInstall(false, true)` and `will-quit` handler now skip `reallyExit(0)` while an update install is in flight, so Electron's relaunch hook actually fires.

## [0.4.3] - 2026-05-19

### Fixed

- **Terminal create failure retry** — a failed `terminal:create` no longer becomes a permanent tombstone. The half-built registry entry is torn down and a "Failed to start terminal" overlay with a Retry button is shown. Retry re-runs `getOrCreate` from scratch without requiring an app restart.
- **Explorer tracked-file dimming** — `gitLsFiles` returns repo-relative paths but the tree used absolute paths, so the tracked-files set never matched. Now prefixed with the repo root.
- **Windows shell resolution** — enhanced fallback logic for finding a usable shell on Windows.

## [0.4.2] - 2026-05-19

### Changed

- **Inline update progress** — the update pill is now the sole affordance (no popover). Click while available starts the download; progress fills inside the pill; on completion, auto-triggers `quitAndInstall` so the app restarts to install.

## [0.4.1] - 2026-05-18

### Fixed

- **Toolbar and welcome page centering** — now inset by sidebar widths so they center within the visible canvas area as sidebars open/close.
- **Minimap popover palette** — uses canonical brand palette instead of muted floating-mode tones.
- **Recent-folder open race** — welcome page awaits `setWorkspaceRootPath` before `createTerminal`, so the terminal reliably gets the right cwd.
- **Welcome page reappearing** — gated on `workspace.rootPath` being empty, so an initialised workspace shows a blank canvas instead of the start page.
- **Per-workspace canvas focus** — sidebar now resolves the workspace's own canvas store when computing children and jumping to panels.

## [0.4.0] - 2026-05-18

First release after the v0.3 series. Focus: error reporting, auto-updater, canvas drawing, and codebase simplification.

### Added

- **Sentry crash reporting** — replaced the homegrown crash reporter with Sentry (`@sentry/electron`). DSN via env var; gated by a `crashReportingEnabled` setting (default on).
- **Auto-updater UI** — in-app update pill in the canvas toolbar. Main-process auto-updater broadcasts status (idle/checking/available/downloading/downloaded/manual/error); renderer subscribes and renders the pill.
- **Freehand pencil drawings** — pencil tool for drawing strokes directly on the infinite canvas. Strokes live in canvas-space, pan/zoom with the workspace, and support click-to-select, drag, color palette, and delete.
- **Terminal URL auto-open** — scans PTY output for URLs and routes them to an existing browser panel (or creates one). Gated by `autoOpenUrlsFromTerminal` setting (default off). Includes a portal registry for driving existing webviews.

### Changed

- **Removed AI config and MCP subsystem** — stripped AI configuration UI, MCP server management, and all related IPC/types/preload bindings.
- **Removed usage tracking** — deleted usage-tracking popover, IPC channels, types, and related sidebar UI.

### Internal

- Coordinate system unit tests (`canvasToView` / `viewToCanvas` / `viewFrame`).

## [0.3.3] - 2026-05-13

Patch release with one canvas-placement papercut.

### Fixed

- **New panels always opened to the right of the focused one**, even when an empty slot sat directly above, below, or to the left. `findFreePosition` in `canvasStore` now rays out in all four cardinal directions from the reference node, jumps past obstructing nodes along each ray, and returns the slot whose center is closest to the reference — so opening a terminal next to a focused panel uses whichever side actually has open space.

## [0.3.2] - 2026-05-13

Patch release with a single terminal-startup fix.

### Fixed

- **"Failed to create terminal: path is outside allowed directories"** — `setWorkspaceRootPath` applied the new `rootPath` optimistically in the renderer but the main-process `workspace:update` that registers the path with `allowedRoots` is async; a `terminal:create` firing in that window failed `validateCwd` in main and surfaced as a red error in the terminal panel (with a restart as the only workaround, because `SESSION_LOAD` preemptively re-adds persisted roots). `terminalRegistry.getOrCreate` now awaits a new `awaitWorkspaceSync()` helper exported from `appStore` before sending `terminal:create`, so any pending workspace create/update lands first.

## [0.3.1] - 2026-05-13

Patch release with two papercut fixes from the v0.3.0 cycle and a file-explorer feature.

### Added

- **File explorer copy/paste** — Copy / Paste entries on the file, folder, and root-background context menus, backed by a new `FS_COPY` IPC that uses `fs.cp` recursively with collision-safe renaming (`copy`, `copy 2`, …). Multi-select copy supported. Paste is disabled when the clipboard is empty.

### Fixed

- **Folder double-click no longer opens every direct child as a tab** — folders now ignore double-click; single-click still toggles expansion.
- **New terminal opens in the picked folder, not `$HOME`** — `setWorkspaceRootPath` only flipped `isRootPathPending` locally and waited for the main-process IPC roundtrip before exposing `rootPath`, so `WelcomePage` spawning a terminal right after picking a folder mounted the panel before the path was readable and the PTY fell back to `os.homedir()`. Now applies `rootPath` (and the derived name) optimistically before the IPC roundtrip.
- **"Cate crashed unexpectedly" dialog after a clean shutdown** — React 18's `logCaughtError` wraps thrown DOM `Event`s as `"Uncaught [object Event]"`, but the existing renderer filter only matched the bare `"[object Event]"` form, so a single non-Error throw during teardown persisted a crash report and resurfaced the dialog on next launch. Extracted `isNonInformativeMessage()` (also matches `"Uncaught [object Object]"` and the generic `^Uncaught \[object …\]$` shape) and applied it on both the `window` error path and the `ErrorBoundary`.

### Internal

- **Renderer source maps in production builds** — crash-report stacks now point at real source locations instead of opaque bundle offsets, which we need to track down whoever is throwing the raw `Event` in the first place.

## [0.3.0] - 2026-04-21

First minor release since the open-source drop. Major focus: unified **Spotlight-style overlays** (command palette, canvas-wide search, panel switcher, saved layouts, MCP editor), **startup resilience** (shell fallback, git-monitor crash, crash-report loop), and a handful of long-standing papercuts.

### Added

- **Canvas-wide search** (`Cmd+Shift+F`) — Spotlight-style multi-source search across workspace files, live terminal scrollback, and open panel titles/paths. Recent-focus ranking (the currently-focused panel always wins), colored type-tile icons per result, inline section dividers. Shortcut is intercepted in the capture phase so it works from inside Monaco and xterm. `toggleFileExplorer` moved to `Cmd+Shift+X` to clear the collision.
- **Saved Layouts manager** — in-app modal (`Cmd+K → "Saved Layouts…"`) for naming, saving, loading, and deleting canvas arrangements (nodes, regions, zoom, viewport). Stored in electron-store; replaces the old `window.prompt` / native "Save As…" dialogs. Matches the search overlay's visual language.
- **Editor buffer persistence for scratch editors** — unsaved content in filePath-less editors survives canvas switches, workspace switches, and app restarts. Stored on the panel itself and round-tripped through the existing session save.
- **Editor tab breadcrumb** — thin strip above Monaco showing the workspace-relative path split into segments (`folder › folder › file.ts`). Hidden for diff mode and scratch editors; full absolute path in the tooltip.
- **Panel switcher (Cmd+E) includes dock-zone panels** — File Explorer, Git, Project List, and Canvas host panel appear alongside canvas nodes. Selecting a dock item reveals its zone (unhiding if collapsed) and activates the correct tab.
- **MCP server editor dialog** — modal for adding and editing `.mcp.json` entries with a full environment-variable key/value list, parsed-args preview, and an inline **Validate** button that spawns the server, probes `initialize`, and shows `serverInfo` + advertised capabilities (tools / resources / prompts / logging) + protocol version. Writes nothing to disk during validation so users can iterate safely.
- **Phase 3 orchestrator plan** committed under `.claude/plans/phase-3-orchestrator.md` so the roadmap travels with the code.

### Changed

- **Command palette, canvas-wide search, saved layouts, and MCP editor** now share one Spotlight-style chrome: `rounded-3xl`, bright `white/20` outline, `backdrop-blur-2xl`, integrated magnifying-glass icon, bolder input text, type-tinted circular icon tiles on each row, inset selection highlight. Three overlays, one visual language.
- **Panel switcher masonry** — replaced the horizontal-scrollbar strip with a centered wrapping grid. Tiles are uniform width (220 px) with heights following each node's real aspect ratio (clamped). Off-screen nodes get a type-tinted placeholder icon instead of a blank tile so every tile conveys what it represents.
- **Dock tab bar** — each tab now carries a type-colored icon (terminal / editor / browser / git / explorer / projects / canvas). Active tab gets a 2 px bright-blue top accent and `font-medium` label. Overflow is handled by flex-shrink + truncate — no more horizontal scrollbar on narrow nodes. Thin inter-tab dividers for rhythm.
- **MCP test probe** now returns server capabilities instead of discarding the `initialize` response — `MCPTestResult` includes `serverInfo`, advertised capability flags, and protocol version.
- `defaultShellPath` default flipped from `/bin/zsh` to `""` (auto-detect) — meaningful on Linux where `/bin/zsh` often isn't installed.

### Fixed

- **Crash-report dialog loop** — `"Cate crashed unexpectedly"` was popping up on every packaged-app launch because `tryUnlink` silently swallowed deletion failures, leaving the report on the pickup path for the next startup. Now atomically renames the pending report into the archive as the *first* step, before parsing or dialog. Cross-device rename falls back to copy+unlink; last-resort delete on failure; all `tryUnlink` failures now log. Renderer side also filters resource-load failures (no more `[object Event]` noise reports) and dev mode skips the dialog entirely.
- **Shell fallback with user-visible banner** — when `defaultShellPath` points at a missing or non-executable binary, terminals used to die instantly with a cryptic `execvp(3) failed.` New `resolveShell()` validates the configured path, falls back through a platform chain, and surfaces a yellow banner inside the PTY explaining what happened and where to fix it. Includes `shellResolver.test.ts` (12 tests) covering the fallback paths.
- **Git monitor crash on unregistered root** — session restore could race ahead of the main-process allowed-roots registration, causing `validateCwd` to throw inside an `ipcMain.on` handler. With no promise boundary, the throw escaped as an uncaught exception and Electron showed a fatal dialog. Now wrapped in try/catch — monitor just doesn't start for the affected workspace, recoverable by re-opening the folder.
- **Git panel stale branch list** — the monitor only emitted updates when the *current* branch or dirty flag changed, so `git branch -d foo` in an external terminal left the sidebar showing `foo` until the next remount. Now also tracks the full local branch list and emits on any membership change. Three poll calls now run in parallel via a small `runGit` wrapper.
- **Shortcut collision** — `Cmd+Shift+F` was bound to both `globalSearch` (new) and `toggleFileExplorer` (historical). The matcher returned `toggleFileExplorer` first, so the new overlay never opened. Moved file-explorer toggle to `Cmd+Shift+X`.
- **Saved-layouts load regressions** — `closeAllPanels` nuked the canvas host panel too, leaving a blank dock center; restored via `ensureCenterCanvas`. Sync calls to `createTerminal/createEditor/createBrowser` then raced ahead of the new canvas's React mount, so nodes landed on the disposed store; now `ensureCanvasOpsForPanel` + `setActiveCanvasPanelId` are called synchronously to anchor the new canvas before nodes are created.

### Internal

- 13 PRs across the release (#3–#5, #7–#15). One commit per feature on main via squash-merge. All commits follow conventional-commits formatting with why-not-what bodies.
- CI builds green across `ubuntu-latest`, `macos-latest`, `windows-latest` for every merged PR.

## [0.2.18] - 2026-04-15

Security and stability hardening release across workspace trust, filesystem boundaries, crash reporting, and continuous integration.

### Added

- **Workspace session trust**: restored sessions are checked before project-controlled state is applied.
- **Crash-report archive**: renderer and main-process crashes are retained with a bounded history for later diagnosis.
- **Electron smoke tests and unit coverage**: CI verifies application startup plus git, path-validation, and session-trust behavior.

### Changed

- **Tighter filesystem sandbox**: workspace roots, web security, feature flags, and preload IPC contracts were hardened together.

### Fixed

- **Release icon generation**: restored the Cate logo asset required by the packaging pipeline.

## [0.2.17] - 2026-04-14

### Fixed

- **Clean application exit**: corrected the final quit/exit call and silenced the production console logger.
- **Release asset publishing**: repaired the workflow that attaches platform builds to a release.

## [0.2.16] - 2026-04-14

### Added

- **File explorer drag-and-drop moves**: move files and folders directly in the explorer and create new entries relative to the clicked folder.

### Fixed

- **Terminal lifecycle leaks**: PTYs and terminal resources are released on crashes and abnormal teardown.

## [0.2.15] - 2026-04-13

### Fixed

- **Safe shutdown**: normal quits no longer trigger `SIGABRT`.
- **Continuous session persistence**: active session state is saved throughout the run instead of relying only on final shutdown.

## [0.2.14] - 2026-04-13

### Fixed

- **Long-session memory usage**: terminal loggers, usage watchers, and caches now release resources when their owners close.

## [0.2.13] - 2026-04-12

### Added

- **Processes and ports overview**: the sidebar can show running workspace processes and listening ports in one popover.

## [0.2.12] - 2026-04-12

### Fixed

- **Quit-time session restore**: workspace state is flushed reliably before exit.
- **Zombie child processes**: terminals and other spawned processes are terminated when Cate closes.

## [0.2.11] - 2026-04-08

### Fixed

- **Embedded browser loading**: the renderer content-security policy no longer blocks browser-panel objects required by Electron webviews.

## [0.2.10] - 2026-04-08

### Changed

- **Canvas, docking, and workspace integration**: refined the in-progress multi-window layout and workspace state flow.

## [0.2.9] - 2026-04-08

### Changed

- **Faster startup**: an inline splash paints before the renderer loads, panel-window restoration is deferred, panel chunks preload in parallel, and background scans wait until idle.

### Fixed

- **Usage scan scope**: usage watchers limit directory depth and ignore unrelated files.

## [0.2.8] - 2026-04-08

### Fixed

- **Fullscreen event typing**: corrected Electron fullscreen listener signatures so the release builds typecheck cleanly.

## [0.2.7] - 2026-04-08

### Changed

- **Electron 41.2.0**: updated the desktop runtime to the current 41.x patch release.

## [0.2.6] - 2026-04-08

Broad work-in-progress stabilization release across docking, the sidebar, updater UI, and usage tracking.

### Added

- **Usage view and model pricing**: inspect usage from the sidebar with model-cost metadata.
- **Dirty-editor close confirmation**: editor buffers register save handlers and warn before being discarded.
- **Visible-panel autofocus**: the largest visible canvas node can receive focus automatically.

### Fixed

- **Updater progress window**: install progress remains visible, closes reliably, and allows enough time for disk-image installation.

## [0.2.5] - 2026-04-07

### Changed

- **Electron 41**: upgraded the desktop runtime and refreshed native packaging.
- **Sidebar polish**: workspace naming and navigation received a visual cleanup.

### Fixed

- **Crisp terminal fitting**: resize work is coalesced and terminal rendering remains sharp at high canvas zoom.
- **Workspace rename**: renamed workspaces persist and display correctly.
- **macOS signing inputs**: the entitlements file is included, and icon generation handles the current `png-to-ico` export.

## [0.2.4] - 2026-04-05

### Added

- **Fallback installer**: when the native updater fails, Cate can download and launch a platform installer directly.

### Fixed

- **Windows installer launch**: detached installers use `spawn` so they survive Cate exiting.
- **Panel drag ghost**: the cross-window drag preview follows the cursor accurately.

## [0.2.3] - 2026-04-04

### Added

- **Terminal scrollback restore**: terminal history is replayed when panels or sessions return.
- **Canvas annotation colors**: annotations can carry distinct visual accents.
- **Isolated development data**: local development no longer shares the packaged application's user data.

### Fixed

- **Terminal scrolling**: restored and focused terminals keep the intended viewport position.

## [0.2.2] - 2026-04-03

### Added

- **File explorer background menu**: right-click empty explorer space to create a file or folder.

### Fixed

- **Terminal scroll retention**: focus changes no longer jump the terminal viewport.
- **Deferred workspace notifications**: notification actions retry until a lazily restored workspace is ready.

## [0.2.1] - 2026-04-03

### Added

- **Structured logging**: renderer and main-process events use a shared logging pipeline.
- **Filesystem path validation**: file operations are constrained to registered workspace roots.

### Changed

- **Session reliability**: closing child windows flushes their state before teardown.

### Fixed

- **Notification error colors**: error notifications use the correct status-dot type.
- **Terminal, browser, resize, and docking polish**: corrected several early multi-window lifecycle edge cases.

## [0.2.0] - 2026-04-02

Major architecture release introducing detachable windows and a VS Code-style docking model.

### Added

- **Multi-window shells**: main, panel, and dock windows share a registry and route to the correct renderer shell.
- **Four-zone docking**: left, right, bottom, and center zones support split layouts and tab stacks.
- **Cross-window panel transfer**: drag panels between windows while preserving terminal scrollback, browser state, and editor position.
- **Canvas panels**: canvases became first-class panels that can live in a dock zone.
- **Persisted window layouts**: dock layouts, detached windows, and multi-workspace state restore across launches.
- **Shell environment resolution**: terminals inherit paths from common version managers and package-manager installations.

### Changed

- **Main-owned workspaces**: workspace records moved to the main process as the shared source of truth.

## [0.1.5] - 2026-04-01

### Added

- **Notification center**: in-app toasts, OS notifications, a bell popover, and notification preferences.
- **Generic coding-agent detection**: terminal activity recognizes Claude Code, Codex, Gemini CLI, Cursor, and OpenCode.
- **Terminal file drops**: drop operating-system files or file-explorer entries into a terminal to insert their paths.

### Fixed

- **Browser panel interaction**: focus, saved URLs, and wheel-event passthrough work reliably.
- **Terminal input and rendering**: Option-as-Meta, WebGL recovery, scroll retention, and shortcut isolation were corrected.
- **Directory drops**: folders no longer create invalid editor panels on the canvas.

## [0.1.4] - 2026-03-31

### Fixed

- **Updater outcomes**: update-available, up-to-date, and error results all produce clear feedback.
- **Release publication order**: a release is published only after every platform build finishes.

## [0.1.3] - 2026-03-31

### Added

- **Full Source Control panel**: push, pull, branch, stash, and diff workflows are available inside Cate.

### Changed

- **Canvas performance**: reduced unnecessary work during common canvas interactions.

### Fixed

- **Panel scrolling**: wheel input scrolls the focused editor, terminal, or browser instead of panning the canvas.
- **Release reuse**: CI skips release creation when the target release already exists.

## [0.1.2] - 2026-03-31

### Changed

- **Focused initial scope**: removed unfinished features and the early AI chat panel from the release build.

### Fixed

- **Panel switcher colors**: all supported panel types map to a valid color.
- **Release assets**: the pipeline uploads packaged files instead of publishing an empty release.

## [0.1.1] - 2026-03-30

### Added

- **Automatic updates**: packaged builds can discover and install newer Cate releases.
- **Collapsible sidebar**: reclaim canvas space without closing sidebar tools.

### Changed

- **Browser URL handling**: entering and normalizing addresses is more forgiving.

### Fixed

- **macOS quarantine guidance**: documented the workaround for unsigned/quarantined early builds.

## [0.1.0] - 2026-03-29

Initial open-source release.

### Added

- Infinite zoomable canvas with pan and zoom controls
- Code editor panels powered by Monaco Editor
- Terminal panels with xterm.js and native PTY backend
- Browser panels for embedded web previews
- Git-aware file explorer sidebar
- Source control sidebar with diff views and worktree support
- AI chat panel with Claude integration
- Command palette for quick command access
- Configurable keyboard shortcuts
- Panel switcher (Cmd+E)
- Workspace session persistence
- Welcome page
- Dock system for panel management
- Dark theme with Tailwind CSS
