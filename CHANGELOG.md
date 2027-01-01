# Changelog

All notable changes to Cate will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/), and this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [2.2.1] - 2027-01-01

Connection compatibility version is still 6; Cate Mobile 0.1.8 or later matches it.

### Changed

- **Titles of busy agents** shimmer about every 2.5 seconds instead of every 8, drawn in steps so it costs about as much CPU as before.

## [iOS 0.1.12 (40)] - 2027-01-01

### Fixed

- **Opening a chat from a notification** no longer leaves it without its top bar, back button and swipe back, and no longer crashes the app when it was closed. Should the bar ever go missing all the same, it comes back by itself.

## [2.2.0] - 2027-01-01

Cate 2.2 redesigns the app, adds areas, notes and skills to the canvas, runs one Cate per computer for all its workspaces, and talks to agents directly. Connection compatibility version is 6; Cate Mobile 0.1.8 or later matches it. Compared with 2.2.0-beta.15, nothing changed in the desktop app.

### Before you update from 2.1

- **Workspaces start empty.** Panels, layouts and relations are not carried over and have to be set up again. The old file is set aside, not deleted. Your project files are not touched.
- **Pair your devices again**, once per computer, and update all of them. Cate 2.1 and Cate Mobile before 0.1.8 cannot connect to Cate 2.2.
- **Some settings start from their defaults**, because settings belong to a device or a computer now, not to a workspace.
- **Skills are installed per workspace**, in `.cate/skills`. Earlier installs are not carried over.
- **Supported agents are Claude Code, Codex, OpenCode and Pi.** Cursor, Grok and Kiro still run as ordinary programs in a terminal. Claude Code needs version 2.1.333 or later.

### Added

- **Canvas areas** group panels in a titled region. Bind one to a worktree, and new panels and agents in it start there.
- **Canvas notes and skills**: write short texts for agents, and search, install and update skills from the canvas toolbar. Draw a line to the agent that should get them.
- **Answer agents in the phone chat**: allow or deny commands, answer questions and approve plans, and see what an agent changed.
- **`cate notify`** lets an agent send you a notification while it works. It is off until you turn on "Agents can send notifications" in Settings.
- **`cate agent send --now`** interrupts an agent and sends the prompt next. `cate agent start --panel <id>` starts an agent in an idle terminal.
- **Switching a worktree keeps the agent**: its session goes on in the new checkout.
- **Sharing a computer** has its own dialog: who can connect, a pairing code and the connected devices.
- **Canvas wallpapers**: five landscapes, or your own image.
- **Run with lid closed** in the keep-awake menu, on computers that support it.

### Changed

- **New design** for the sidebar, menus, dialogs, settings and the first start.
- **One Cate per computer**: a paired device can open every workspace on it. Workspaces open when you select them and close by themselves once nothing needs them.
- **Agents are followed directly** instead of through hooks in your projects. Codex needs no hook approval, and Cate writes no agent files into your projects any more.
- **Lines on the canvas have a direction**, and only drawn lines carry context to an agent.
- **Window layouts** belong to each device, so arranging a window no longer changes it for others.
- **A terminal on two screens** keeps one size. The other screen shows it small and can take it over.
- **Needs attention** tells you once, when an agent and all commands and subagents it started are done.
- **Terminal and editor font** settings are gone; both use one built-in code font.

### Performance

- **Workspaces** open and switch faster, with their terminals in the first frame.
- **Windows and browser panels out of sight** stop drawing, and idle windows no longer redraw all the time.

### Fixed

- **Queued prompts** are no longer held forever, lost while an agent starts, or left unsent in its input.
- **Duplicated terminal output** after zooming the canvas during long agent sessions.
- **Terminals** no longer jump through sizes when you open, restart or switch to one.
- **Closing terminals and editors** checks for running programs and unsaved work at that moment.
- **Saved workspaces**: a state file that cannot be read no longer opens an empty workspace over your layout.
- **Windows**: console windows no longer flash, and in-app updates find their installer.

### Security

- Update `dompurify` to 3.5.1 and `ws` to 8.23.0.

## [iOS 0.1.11 (39)] - 2027-01-01

### Changed

- **Images in a phone chat** stay on the phone, up to 200 MB, and show at once the next time, also after the app was closed. Forgetting a computer removes its images.

### Fixed

- **The back button and the swipe back** in a phone chat no longer go missing. Home hid the bar that every screen shares.
- **The first prompt of a new agent** shows once in the phone chat, not also as a queued message.

## [2.2.0-beta.15] - 2026-12-31

Connection compatibility version is still 6; Cate Mobile 0.1.10 (38) matches it. 0.1.8 and 0.1.9 still connect.

### Added

- **`cate notify "<text>"`** lets an agent send you a notification while it works on. It shows like Cate's other notifications, on the computer and the phone, and opening it shows the panel it came from. It is off until you turn on "Agents can send notifications" in Settings.
- **A question from an agent** is told as one, not as a request for permission. When one typed answer is enough, the phone notification has Reply, and it answers that very question. It works the same for Claude Code, Codex, OpenCode and Pi.

### Changed

- **Cate talks to Claude Code, Codex, OpenCode and Pi directly** instead of guessing from their hooks. When a turn starts and ends and what an agent asks comes from the agent itself. Answers from a chat go to the very question they are for, also while someone types in the terminal, and Codex, OpenCode and Pi take prompts and interrupts without keystrokes.
- **Codex needs no hook approval any more**, and works with Cate in every folder. In Cate's terminals `codex` runs on a server of its own that Cate follows. Cate no longer writes to a project's `.codex/hooks.json`, and takes its old entries out. `codex exec` and a Codex started by its full path run as without Cate, so their status is not shown.
- **Nothing of Cate's in your projects any more**: OpenCode and Pi get Cate's code with the terminal too, not as a file in `.opencode` or `.pi`. All four agents work with Cate in every folder, not only in the workspace, and Cate takes its old files out. OpenCode started with a configuration of your own in `OPENCODE_CONFIG_CONTENT` keeps it.
- **Claude Code 2.1.333 or later** is needed for Cate's integration, and Cate says so when yours is older. Cate no longer writes to a project's `.claude/settings.local.json`, and takes its old entries out.
- **Image previews** in a phone chat load faster: the computer sends large PNG and JPEG files as small previews, and the whole image only when you open it.
- **Switching workspaces** shows the canvas with all its panels and terminals in the first frame, instead of empty terminals and panels appearing one after another.
- **Loading panels** keep their own bar and file tree while a file, a browser page or a review is on its way, with a spinner only where the content goes. The first file opened in a window shows its panel sooner.
- **Terminals fade in** once they have their size, on the desktop and the phone, instead of flashing.

### Fixed

- **A busy Cate loses nothing an agent says**: Claude Code, Codex, OpenCode and Pi keep telling it for up to a minute, and go on with their work after three seconds. What arrives late shows with its real time and in its place in the chat, and what arrives twice counts once.
- **Moving a Codex, OpenCode or Pi session** to another worktree no longer loses the next prompt to the old one while it still closes.
- **Codex no longer "runs in background" forever** when Cate heard only after a turn that its command had ended.
- **Agents that Pi started** stay in the chat as ended when you interrupt their turn, instead of disappearing.
- **"Compacting" no longer blocks a chat**: Claude Code now summarizes long conversations ahead of time and never says that it is done. The chat then showed "Compacting" and held back every message.
- **Prompts typed in Claude's terminal while it works** show in the chat. They were missing before.
- **Claude going on with a waiting prompt**, also after an interrupt, shows as working in the chat instead of idle.
- **A command Codex killed on an interrupt** no longer shows as running in the background.
- **An agent's status no longer gets stuck**: when Claude Code, Codex or Pi itself says that it is done, asks something or works again, Cate goes by that if its other signals missed it. Threads, notifications, the chat and `cate agent` follow, and waiting prompts go out.
- **Chats and threads that stood still after a reconnect** go on. A chat missed all new messages then, and threads kept their old status.
- **A prompt sent now** always goes out, also when the end of the interrupted turn is never seen. Stopping OpenCode also works a few seconds after an earlier stop.
- **`cate agent wait`** returns when an agent asks for an approval or has a question, and `cate agent list` says so. It no longer returns between a turn and the next one that follows at once.
- **An agent whose subagents still work** no longer asks for attention for a moment when its own turn ends.
- **A Codex command you deny** no longer shows as running in the background for a moment.
- **An agent that asks several questions**, or for several commands at once, keeps showing that it asks until the last one is answered.
- **A terminal nobody can see** (its window minimized or covered, its panel panned out of view or behind a maximized pane) is no longer in use there, so another computer or the phone can have it.
- **Split panels on a canvas** show their terminals on two computers at once, like every other canvas panel.
- **Keep awake** is one state per computer: the button no longer resets for a moment when you switch between its workspaces. Its shortcut also works while no workspace is open.
- **Installing an agent or signing in** happens once at a time per computer. Settings shows it whichever workspace runs it, with its terminal and Cancel, also while no workspace is open.
- On Linux, an agent no longer shows as finished for a moment while it starts.
- **A very short Codex turn** no longer shows a command as started after the turn was over, and its prompt no longer shows as not taken.
- **A prompt sent while Codex opens its session**, such as just after moving it to another worktree, waits for it instead of getting lost.

## [iOS 0.1.10 (38)] - 2026-12-31

What is new in chats needs Cate 2.2.0-beta.15 on the computer.

### Added

- **Messages agents send you** with `cate notify` arrive on the phone, and opening one shows the panel it came from.
- **The phone says when alerts are not arriving** from a computer, and when iOS notifications are off for Cate, with a button to iOS Settings.
- **Answer an agent in the phone chat**: allow or deny a command, shown whole. It works the same for Claude Code, Codex, OpenCode and Pi, and denying always stops the turn.
- **Always allow from the phone**, when the agent offers it. The button says exactly what is allowed from then on, and for how long.
- **Answer an agent's questions in the phone chat**: pick one or several options, or write your own answer. That includes the questions Codex's newer models ask while they work on, which stay open after the turn.
- **Approve a plan in the phone chat**: read it, start on it, or say what to change. For Claude Code and Codex, the ones that plan.
- **What an agent changed** shows in the phone chat: each edit and new file with its added and removed lines, for Claude Code, Codex, OpenCode and Pi. Needs this version on the computer.

### Changed

- **Every tool call in a phone chat has its own row**, with its image under it, instead of folding into one "14 steps" row. It shows commands, files read, written and edited, searches, the web and questions, not an agent's own housekeeping such as looking up tools.
- **Images in a phone chat** open large over the chat, to zoom into and drag away. **Open on canvas** there opens the file in a panel, as a tap did before.

### Fixed

- **The open phone app shows a banner** for every agent but the one on screen, instead of waiting for a push. The same event does not show twice.
- **Tool calls in a phone chat** always show in the order things happened. One could stay above a message that came before it, or above the last reply when it ran after it.
- **The phone app recovers** when iOS ends its connection process in the background: open chats and terminals go on instead of standing still.
- **The phone's terminal** fills the space down to the keys, without the gap, and fades out there.
- **A terminal in use on another device** no longer shows in the wrong size on the phone before saying so.
- **A terminal is in use on the phone** only while you look at it there. Opening the agent's chat over it now gives it back to the desktop.

## [iOS 0.1.9 (37)] - 2026-12-29

Needs Cate 2.2.0-beta.11 or later on the computer, like 0.1.8.

### Fixed

- **Needs attention** waits until every background command and subagent of an agent ended. The same as build 36 of 0.1.8, now for the App Store. (#920)

## [2.2.0-beta.14] - 2026-12-29

Connection compatibility version is still 6; Cate Mobile 0.1.8 (builds 32 and 34 to 36) matches it.

### Fixed

- **Needs attention** waits until everything an agent started is done: while a background command or a subagent still runs, the agent shows as working, and you are told once when all of it ended. It works the same for Claude Code, Codex, OpenCode and Pi. You can still send it prompts meanwhile. (#920)
- **A question from a subagent** after its agent's turn ended now sends a notification. (#920)

## [iOS 0.1.8 (36)] - 2026-12-29

### Fixed

- **Needs attention** waits until every background command and subagent of an agent ended, as on the desktop. (#920)

## [2.2.0-beta.13] - 2026-12-28

Connection compatibility version is still 6; Cate Mobile 0.1.8 (builds 32, 34 and 35) matches it.

### Added

- **`cate agent send --now`** interrupts what an agent does and sends the prompt next, before what is queued. It works the same for Claude Code, Codex, OpenCode and Pi, also while a permission dialog is open, which it dismisses without allowing the command. (#917)

### Changed

- **`cate agent send`** says on stderr whether the prompt was sent, is queued or interrupts the agent, so an agent no longer takes a queued prompt for one that runs. The cate-cli skill explains when to use which. (#917)

### Fixed

- **Claude Code** no longer shows as running forever when a prompt was entered just as its turn before ended. (#917)
- **Images and files outside the project** open from an agent's chat on the phone again. They are copied into the checkout's `.cate/tmp`, like files dropped on the desktop. (#918)
- **Screenshots and long page text from `cate browser`** are saved in the checkout's `.cate/tmp` too, so every panel can open them. (#918)

## [iOS 0.1.8 (35)] - 2026-12-28

### Changed

- **Writing to a working agent** interrupts it and sends your message next, instead of waiting for its turn to end. (#917)
- **Photos and files you attach** go into the checkout's `.cate/tmp`, like files dropped on the desktop. (#918)

## [2.2.0-beta.12] - 2026-12-28

Connection compatibility version is still 6; Cate Mobile 0.1.8 (builds 32 and 34) matches it.

### Changed

- **A short wait for a terminal** shows no spinner any more; one appears only after 200 ms. (#915)

### Fixed

- **Terminals** no longer jump when you restart one, or come back to one whose panel changed size while it was hidden. (#915)

## [iOS 0.1.8 (34)] - 2026-12-28

### Fixed

- **Sent prompts** all stay in the chat until the conversation shows them, also when several go out quickly one after another. Build 32 fixed this only for a late reply.

## [2.2.0-beta.11] - 2026-12-27

This beta makes agents on the phone clear to follow and fixes queued replies that never went out. Connection compatibility version is now 6; Cate Mobile 0.1.8 (build 32) matches it.

### Before you update

- **Update the desktop app and the iPhone app together.** Devices on compatibility 5, including Cate Mobile 0.1.7 (build 31), cannot connect to a computer on this beta.

### Fixed

- **Queued replies** are no longer held forever when another agent CLI runs inside a command, or when an agent's hooks come late, twice or not at all. (#912)
- **Terminals** no longer jump through sizes when you open one or switch to it, on the canvas, in the dock and between workspaces. (#911, #914)

## [iOS 0.1.8 (32)] - 2026-12-27

### Changed

- **The last line of a chat** always says what is happening: the running tool and for how long, compacting, a question for you, work in the background, a failure or an interrupt. The same for Claude Code, Codex, OpenCode and Pi.
- **Tool calls** show what they are for, the command, whether they run, finished or failed, and how long they took. Open one for the whole command and its output.
- **Agents an agent started** show what they do right now, and their chats show their steps.

### Fixed

- **Images outside the workspace** open from the chat.
- **A sent prompt** stays in the chat when the reply before it arrives late.
- **Error messages** say what went wrong instead of naming a JavaScript error.

## [2.2.0-beta.10] - 2026-12-27

This beta is mostly about using agents and terminals from the phone. Connection compatibility version is now 5; Cate Mobile 0.1.7 (build 31) matches it.

### Before you update

- **Update the desktop app and the iPhone app together.** Devices on compatibility 4, including Cate Mobile 0.1.6 (build 30), cannot connect to a computer on this beta.

### Added

- **Copy Panel Reference** in a panel's menu copies its name and id. (#909)

### Changed

- **A terminal on two screens** keeps one size. The screen that holds it keeps it; the other shows it small with what its agent does, and can take it over. (#909)
- **Canvas terminals** take their size from the panel alone. (#909)
- **Terminal and editor font** settings are gone; both use one built-in code font. (#909)

### Fixed

- **Interrupting opencode** is now always noticed. (#909)

## [iOS 0.1.7 (31)] - 2026-12-27

### Added

- **What the agent is doing** shows in chat: the running tool, compacting, a failure or an interrupt, and the agents it started with their chats.
- **Images and file previews** in chat.
- **A keyboard bar for terminals**, with Ctrl, Alt, arrows and paste, and better tap and swipe handling.
- **Pick the spot** for new panels, notes and areas on the canvas, and add skills.

### Changed

- **Long chats** open on the latest messages and load earlier ones as you scroll.
- **A terminal held by another screen** says so, and you can take it over.

## [2.2.0-beta.9] - 2026-12-26

This beta simplifies workspaces, connections and the first start. Connection compatibility version stays 4, so paired devices keep working; Cate Mobile 0.1.6 (build 30) has the matching changes.

### Added

- **Check out origin/main** from the main checkout's menu in the worktree menu. Cate refuses while there are uncommitted changes. (#907)

### Changed

- **Workspaces** no longer have Stop or Close. Selecting one opens it, it closes by itself once nothing needs it, and Remove takes it off the list. The "Not open" group is gone. (#907)
- **Overlapping folders**: when a folder overlaps an open workspace, Cate offers to close that one and open the folder. (#907)
- **Computers that never sleep**, such as servers: a workspace closes once no device is connected and no program runs in it. (#907)
- **Connections** only carry context to the panel they point at. Agents are no longer told where their own context goes, and a terminal's status line shows only what flows in. (#907)
- **First start**: the tour begins when a canvas is on screen, and it is one step shorter. (#907)
- **Declining to trust a folder** leads back to the welcome screen. (#907)

### Fixed

- **Update from origin/main** works in the main checkout. (#907)
- **Worktree errors** show in the same dialog as other errors. (#907)
- **Opening and reconnecting** show at the same height as other dialogs. (#907)

## [iOS 0.1.6 (30)] - 2026-12-26

### Changed

- **Workspaces** no longer have Stop or Close. Opening one is enough, and it closes by itself once nothing needs it.
- **Overlapping folders**: when a folder overlaps an open workspace, you can close that one and add the folder.
- **An agent's connections** list only what gives it context.

## [2.2.0-beta.8] - 2026-12-25

With this beta a computer runs one Cate daemon for all its workspaces, and devices connect to the computer instead of to each workspace. Connection compatibility version is now 4; Cate Mobile 0.1.6 (build 29) matches it.

### Before you update

- **Pair your devices again.** Pairing is per computer now, and earlier pairings are not carried over.
- **Every connected device needs a version with connection compatibility 4.** Update the iPhone app to 0.1.6 (build 29). Cate Mobile 0.1.5 and earlier desktop versions cannot connect to a computer on this beta.
- **Some settings start from their defaults.** Settings belong to the device or to a computer now, no longer to a workspace, and the affected ones are not carried over.

### Added

- **Sharing a computer** has its own dialog, opened from the sidebar: who can connect, a pairing code and the connected devices. (#904)
- **Dismiss button** on the cards in Needs attention. (#904)

### Changed

- **Paired devices** can open every workspace on the computer. (#904)
- **Sidebar**: workspaces are grouped by computer once there is more than one. Every device shows all workspaces of a computer, open or not. Removing one removes it for every device, and hiding one on a single device is gone. (#904)
- **Settings** show a computer picker when there are several computers. Agent CLIs and accounts are set up per computer, one switch lets agents control Cate, and the Availability setting is gone. (#904)
- **Saved browser passwords for agents** is one setting per computer, off by default. (#904)
- **Closing workspaces**: a workspace stops shortly after the last device leaves it, once its agents are done. Cate asks first if a command would end. After a dropped connection it waits 5 minutes, and Keep awake keeps it running. (#904)
- **Areas bound to a worktree**: binding moves the area's panels there and asks once about those that would lose work. New panels and agents in the area start in that worktree. (#905)
- **Areas, notes and skills** no longer have a color of their own. A bound area shows its worktree's color. (#905)
- **Canvas panels** fade in and out with their content. (#905)
- **Connections** scale with the canvas like everything on it, including the X that removes one and how close you have to point. (#906)

### Fixed

- **Updates on Windows**: in-app updates to a beta find their installer. (#903)
- **Workspaces on a computer that cannot be reached** show as not connected instead of not open. (#904)

### Known issues

- A computer you forget while it is offline keeps sending notifications to the iPhone until the phone is removed on that computer.

## [iOS 0.1.6 (29)] - 2026-12-25

This build brings the iPhone app in line with Cate 2.2.0-beta.8. Connection compatibility version is now 4, so it only connects to computers on that beta or later, and you pair each computer again.

### Added

- **Computers with their workspaces**: connect to a computer once and open any workspace on it. Add a folder as a workspace, and rename or remove workspaces from their row.

### Changed

- **Areas, notes and skills** no longer have a color of their own. An area bound to a worktree shows that worktree's color.
- **Areas bound to a worktree**: new panels and agents in the area start in that worktree.

## [2.2.0-beta.7] - 2026-12-24

This beta adds areas, notes and skills to the canvas, turns drawn lines into the one way context reaches an agent, and keeps window layouts per device. Connection compatibility version is now 3; Cate Mobile 0.1.5 (build 27) matches it.

### Before you update

- **Workspaces start empty.** The saved workspace format changed and older files are not carried over: panels, layouts and relations have to be set up again. The old file is set aside, not deleted. Your project files are not touched.
- **Every connected device needs a version with connection compatibility 3.** Update the iPhone app to 0.1.5 (build 27). Cate Mobile 0.1.4 and earlier desktop versions cannot connect to a workspace on this beta.
- **Skills are installed per workspace now**, in `.cate/skills`. Earlier installs are not carried over, and files already in folders such as `.claude/skills` stay where they are.

### Added

- **Canvas areas**: a titled region that moves with what is in it. Bind one to a worktree and panels created in it start there. Its header shows working and waiting agents and changed lines, and opens a review of the area. (#889)
- **Canvas notes**: short texts that reach an agent through a line, or are sent to it as a prompt. Agents can use `cate canvas note` and `cate canvas area list`. (#889)
- **Skills on the canvas**: search, install, update and remove skills from the canvas toolbar, and draw a line from a skill to the agent that should use it. You can add and remove the repositories the catalog reads. (#889)
- **Switching a worktree keeps the agent**: a terminal's agent continues its session in the new checkout. Cate asks first when the agent is working. (#898)
- **Canvas wallpapers**: five landscapes, or your own image, in Settings > Appearance. (#885, #892)
- **Run with lid closed** in the keep-awake menu, on computers that support it. (#889)

### Changed

- **Context flow**: a line says where context goes, from source to receiver, and only drawn lines carry it. Areas can be connected as a whole. Click a line to remove it, drag it to bend it. (#889)
- **Window layouts** belong to each device. Splitting or arranging a window no longer changes it for everyone else in the workspace. (#889)
- **Worktree menu**: one line and one status per worktree, only the actions that apply, and one field that finds pull requests and branches or names a new branch. (#889)
- **Worktree colors** are easier to tell apart. Existing worktrees keep theirs. (#900)
- **Recommended spots** in Settings > Canvas is now a number from 0 to 6: 1 places something new at the best spot, 0 lets you click where it goes, and you can pan and zoom while you do. It replaces the on/off setting and starts at 6. (#902)
- **Canvas movement** glides in one motion for reveals, zoom buttons, fit and keyboard navigation. (#891)
- **Browser viewport size** is set in the Viewport submenu and applies as you leave a field. (#889)
- **Buttons and fields** look and behave the same across panels, settings and menus, and the PDF viewer can reset its zoom. (#889)

### Performance

- **Workspaces** open and switch faster. Terminals stay ready off screen for a while instead of replaying their output. (#889)
- **Windows out of sight** stop drawing. (#889)

### Fixed

- **Browser menu**: the size fields take what you type, and zoom goes one step further with every press while the menu is open. (#889)
- **Submenus** show their digit keys and take them as soon as they open under the pointer, not only after a click. (#902)
- **Recorded agent edits** include what shell commands write, also right at the start or end of a tool call on Linux and Windows. (#889)
- **Saved workspaces**: a state file that cannot be read no longer opens an empty workspace over your layout, and one damaged unsaved file no longer keeps a workspace from starting. (#894)
- **Prompts to agents outside the workspace** are held and explained instead of failing one after another. (#890)
- **Windows**: console windows no longer flash. (#887)
- **Review picker**: choosing Changes on a terminal always shows its choices. (#888)
- **Agent limits** are read only after you trust a workspace. (#889)

## [iOS 0.1.5 (27)] - 2026-12-24

This build brings the iPhone app in line with Cate 2.2.0-beta.7. Connection compatibility version is now 3, so it only connects to workspaces on that beta or later.

### Added

- **Areas, notes and skills on the canvas map**: add areas and notes from the + menu, move, color and delete them with a long press or their menu, and see which agents in an area are working or waiting. Send a note to an agent, or review an area's changes.
- **Areas can be connected as a whole** by dragging from the ports on their sides.

### Changed

- **Agent status line** lists where an agent's context comes from.
- **Worktree colors** are the same six as on the desktop. Existing worktrees keep theirs.

### Fixed

- **Agents started outside the workspace** are shown as such instead of failing every prompt.

## [2.2.0-beta.6] - 2026-12-13

This beta improves the terminal footer and adds a menu to the sidebar's Needs attention cards.

### Added

- **Needs attention cards**: right-click a card to review the agent's changes, dismiss a completed turn, rename the agent, or close its terminal. (#880)

### Changed

- **Connected panels in the terminal footer**: panel buttons keep their width and scroll sideways with a mouse wheel or trackpad. Faded edges show when more buttons are available. (#880)

### Fixed

- **Agent card menus** close as soon as the card disappears. The next time the agent waits, its card is ready for a new interaction.
- **Renaming a panel in the sidebar** keeps Backspace and Delete in the rename field, so those keys cannot close selected workspaces while typing. (#880)

## [2.2.0-beta.5] - 2026-12-12

This beta fixes closing terminals in workspaces that still run an earlier version of Cate. Connection compatibility version remains 2. Cate Mobile 0.1.4 (build 26) already includes the fix.

### Fixed

- **Closing a busy terminal in a workspace on an earlier version**: Cate asks before it stops the running program, then closes the terminal. In 2.2.0-beta.4, closing such a terminal did nothing when the workspace's runtime was still on 2.1.3 or 2.2.0-beta.3. This happens while another connected device or running work keeps the runtime from updating.

## [iOS 0.1.4 (26)] - 2026-12-12

This build brings the iPhone app in line with Cate 2.2.0-beta.4. Connection compatibility version remains 2.

### Added

- **Directional relations**: the canvas map shows a relation's direction with an arrowhead. An agent's status line lists every panel its relations lead to and offers Disconnect for the ones it connects to directly.
- **Agent integration state**: agents show when Cate integration is not confirmed.

### Changed

- **Supported agents** are Claude Code, Codex, OpenCode and Pi.
- **Threads** contain agents only. Finished commands in plain terminals no longer appear there.
- **Loading states** use a spinner instead of a trailing ellipsis.

### Fixed

- **Closing terminals** checks for a running program at the moment you close, and switching a worktree asks the same way before it stops one.
- **Opening a changed file from a review** goes to the panel already showing it instead of always opening a new one.

## [2.2.0-beta.4] - 2026-12-12

This beta gives panel relations a direction, reworks how agents start and take their first prompt, and cuts background CPU use. Cursor, Grok and Kiro are no longer supported agents. Connection compatibility version remains 2. Cate Mobile stays at 0.1.3 (build 24).

### Before you update

- **Cursor, Grok and Kiro** are no longer detected as agents. They still run as ordinary programs in a terminal, without status, threads, chat, context or prompts from Cate. A terminal with a saved session of one of them comes back as a plain shell. Edits they recorded stay in Agent Review under the agent's id.
- **Relations keep the direction they were drawn in.** One that was drawn from a panel into a terminal gives that terminal no context until you redraw it starting at the terminal.

### Added

- **Directional relations**: a relation goes from its source to its target, shown by an arrowhead on the canvas. A terminal gets everything its relations lead to as context, through other panels, up to and including the next terminal. Connected editors, the terminal footer and the canvas highlight follow the same path. (#872)
- **Start an agent in an existing terminal**: `cate agent start --panel <id>` runs the agent in an idle terminal. A terminal with a running program is refused with `terminal-busy`. (#877)
- **Agents that wait for a person say why**: `cate agent list` shows whether Cate integration is off, needs approval or is not confirmed, and `cate agent wait` returns at once instead of running into its timeout. Panels show the new "Cate integration not confirmed" state. (#877)
- **Close All Tabs** in the tab bar menu closes every tab of that stack. (#877)

### Changed

- **Supported agents** are Claude Code, Codex, OpenCode and Pi. (#877)
- **Starting an agent** opens its interactive session, and the first prompt goes through the same queue as every later one. `cate agent send` queues prompts while the agent is still starting. Cate does not type into an agent until it is at its prompt, so a startup dialog such as Claude Code's folder trust no longer swallows the first prompt. (#877)
- **Threads** in the desktop sidebar contain agents only. Plain terminals no longer appear under Needs attention when a command finishes. (#873)
- **Peeking at panels** from the sidebar glides the canvas from one panel to the next, and leaving puts your tabs and view back. (#877)
- **Context in the terminal footer**: click the context state to preview what is sent, right-click it to change the mode. (#872)
- **Loading states** use a spinner instead of a trailing ellipsis. (#869)
- **`cate` exit codes**: a command the runtime refuses exits with 1. Code 3 now only means that Cate could not be reached. (#877)

### Performance

- **Browser panels** that are off screen or in a minimized window stop drawing. A busy page used 8 to 10% CPU there and now uses almost none. Pages an agent works on stay awake until two minutes after its last command. (#871)
- **Idle windows** no longer redraw every frame for the activity shimmer, busy icons, the agent cursor or background blurs. (#869)
- **Claude Code titles** are read from the new part of a transcript only, not from the whole file on every event. (#871)

### Fixed

- **Duplicated output in long agent sessions**: zooming the canvas no longer resizes the terminal, which made Claude Code redraw and leave old frames in the scrollback. (#875)
- **Canvas zoom**: panels that come into view while zooming out appear right away instead of popping in later. (#876)
- **Closing terminals and editors**: Cate checks for running programs and unsaved work at the moment you close, so a program started just before is no longer missed. (#877)
- **Prompts to agents**: a prompt sent while the agent still draws its screen is submitted instead of staying in its input unsent. (#877)
- **Opening files**: a file opens in one editor, also when it is reached through a symlink. (#877)
- **Dragging between windows**: dropping a panel on another Cate window that cannot take it cancels the drag instead of opening a new window on top. (#874)
- **Menus** take keyboard focus when they open and give it back when they close, which fixes missing digit keys in the footer and keep-awake menus. A menu also stays open while a confirmation it opened is showing. (#872, #877)
- **Sidebar**: rows behind the bottom utility bar react to hover and clicks. (#868)
- **macOS computer name**: a running workspace no longer makes macOS report that the computer's name is already in use and rename it.
- **Same-network connections** are announced again when the computer's addresses change.
- **Agent detection on Linux** recognizes CLIs whose process reports a generic thread name.
- **Copying a terminal's working directory** copies where the terminal is now. (#873)
- **Agent browser network log**: a request keeps its HTTP status when its body is cancelled, and such requests no longer count as failed. (#877)
- **GitHub actions in Cate** no longer wait on a hidden `gh` prompt. (#877)

### Security

- Update `dompurify` to 3.5.1 and `ws` to 8.23.0. (#865, #867)

## [2.2.0-beta.3] - 2026-12-08

This redesign beta updates the desktop sidebar and ships Cate Mobile 0.1.3 (build 24). Connection compatibility version remains 2.

### Changed

- **Desktop sidebar** remembers which workspace and attention sections are collapsed. Background workspace rows open the workspace and offer Stop in their context menu.

### Fixed

- **iOS appearance** fills the screen with the active theme in workspace, pairing, chat, browser tabs, file browsing, and review views.

## [2.2.0-beta.2] - 2026-12-07

This redesign beta updates desktop and iOS together. Cate Mobile 0.1.3 (build 23) shares connection compatibility version 2 with the desktop beta.

### Added

- **iOS home and settings** bring agent threads and workspaces together with search and provide a dedicated screen for device settings.

### Changed

- **Agent threads** use shared activity and attention states across desktop and iOS, including agents whose hooks are missing or awaiting approval.
- **iOS appearance** follows the active Cate theme across workspace panels and agent chats.
- **Desktop workspace controls** update the sidebar, workspace pickers, connection feedback, and onboarding.

### Fixed

- **Panel transitions** keep session snapshots aligned with the panel type during replacement and improve drag, connection, and dialog interactions.
- **Agent conversations and changes** improve transcript recovery and reduce stale change counts during active sessions.

## [2.2.0-beta.1] - 2026-12-06

Beta of the Cate redesign (#857), built from the `redesign` branch before it merges.

## [2.1.3] - 2026-11-29

This patch fixes mouse input in reattached terminals and preserves panel title colors while agents work. Connection compatibility version remains 2.

### Fixed

- **Terminal mouse input** resumes normal text selection and scrolling after a terminal app turns off mouse tracking, even if the terminal reattaches while that change is still arriving.
- **Panel title colors** stay consistent while agents are active, including titles tinted by their worktree. The moving highlight follows the active theme.

## [2.1.2] - 2026-11-22

This patch speeds up Agent Review, improves saved login and signup handling, and upgrades the desktop app to Electron 45.4.1. Connection compatibility version remains 2.

### Changed

- **Agent Review** groups edits by terminal and file, loads large diffs in pages, and preserves the terminal filter when opened from a terminal's Changes overlay. Recorded-change loading and Git attribution are faster.
- **Browser panels** defer the first load of off-screen pages until you show them or an agent requests them.
- **Cate CLI** scopes `cate browser tab list` to the targeted browser panel and accepts `--panel` for `agent read`, `panel close`, and `panel set`. The Cate API version is now 12.

### Fixed

- **Browser credentials** fill paired passwords when selecting a saved username, fill signup confirmation fields associated with the form, and detect signups submitted through buttons outside a form.
- **Browser navigation on Windows and Linux** skips the macOS passkey availability check that could block webviews from loading.
- **Terminal appearance** uses the active terminal theme behind the grid, avoiding a two-color flash while a new terminal sizes itself.

## [2.1.1] - 2026-11-20

This patch improves workspace stability, preserves canvas views between visits, and simplifies context sharing between related agents. Connection compatibility version remains 2.

### Fixed

- **Workspace stability**: prevent runtime crashes when Git exits before reading a batch of changed file paths, including in folders without a Git repository. Handle local client disconnects safely while a workspace is starting.
- **Browser connections**: handle disconnected CONNECT and WebSocket clients during proxy setup and error responses, and release pending connections when the proxy closes.
- **Canvas views**: remember each workspace's pan and zoom on the client device when switching workspaces or reopening the app.
- **Cursor agents**: support native prompt hooks for injecting context from related panels.

### Changed

- **Agent context**: share related-panel context automatically and simplify the connection controls.

### Removed

- **Legacy stable upgrade import**: remove the one-time importer shipped in 2.1.0. Upgrade older stable installations through 2.1.0 first to import supported workspace state.

## [2.1.0] - 2026-11-20

Cate 2.1 brings shared workspace runtimes, encrypted device pairing, remote machines and terminal-based agents to the stable channel. Connection compatibility version is 2; paired clients must support the same compatibility version.

### Added

- **Shared workspaces**: one background runtime per workspace keeps terminals, agents and files available across app restarts, with live layouts and presence for connected devices.
- **Remote access**: pair devices over the local network or Cate Connect, and open folders on SSH hosts and WSL with runtime installation handled by Cate.
- **iPhone companion**: connect to paired workspaces to follow agent chats and use terminals, editors, browsers and reviews.
- **Terminal agents**: start supported agent CLIs, including Pi, follow conversation history and usage, queue prompts, send attachments and interrupt or withdraw work.
- **Browser automation**: handle page dialogs, frames, dropdowns, uploads, console and network logs, saved logins and offscreen screenshots without taking focus from your work.
- **Canvas wallpapers**: choose the Lighthouse and Snowy Pass landscapes.
- **One-time stable upgrade import**: when upgrading from a recorded stable version before 2.1.0, import trusted local workspace layouts, supported panels, worktree metadata, relations, unsaved editor content, terminal history, workspace settings and shared browser data. Original files remain intact. Fresh installs and beta installations are excluded, and existing runtime state is never overwritten.

### Changed

- **Review and Git**: Review focuses on recorded agent edits; working changes, comparisons, commits and branches live in the repository overlay.
- **Workspace navigation**: arrange local, remote and paired workspaces in one sidebar, reopen recent workspaces with retained access, and manage availability and sharing in dedicated controls.
- **Runtime updates**: install the bundled runtime automatically and update older runtimes when safe, with explicit confirmation when a restart would interrupt work.
- **Memory and responsiveness**: load optional runtime modules and browser guests on demand, cull offscreen canvas panels, virtualize review diffs and release offscreen previews and idle browser pages while preserving their state.
- **Worktrees**: delete multiple worktrees together and recover missing checkout paths.
- **Settings and CLI**: separate device and workspace settings, generate CLI commands from the runtime API, and use each agent CLI's native account and configuration.
- **PDF previews**: show all pages in one continuous scroll.

### Fixed

- **Canvas input**: apply the first pan immediately after idle or backgrounding and keep browser surfaces aligned during gestures.
- **Workspace feedback**: show clear loading, connection and failure states in runtime-backed views, including during reconnects and updates.
- **Terminal recovery**: reset TUI input modes when returning to a shell, retain CLI access after runtime updates and preserve the screen and working directory after one-shot commands.
- **Agent conversations**: restore history before the first prompt and replace stale messages and tool steps when a CLI resets or switches conversations.
- **Editors and reviews**: protect unsaved recovery snapshots, retain copied selections across virtualized diffs and hide the files sidebar during dragging.
- **Browsers and skills**: retain native local networking, resolve focused editors and login forms inside nested or cross-origin frames, avoid duplicate password-save prompts and restore missing bundled skill files while respecting explicit uninstalls.

### Removed

- **T3 Code, missions and Hermes integration**: supported agents run as terminal CLIs; `cate agent start` replaces missions and `cate codingAgent`.
- **Cate credits and workspace-managed agent API providers**: agents use their native accounts and configuration.
- **`cate notify`** and its setting; the former Review CLI and review completion protocol.

### Upgrade notes

- Beta installations already use the new workspace model and skip the stable upgrade importer entirely.
- Local projects without a recorded trust decision require reopening and trusting them. Their original layout files remain available but are not imported automatically.
- SSH and WSL connection details are retained; their older workspace layouts remain on the remote host and require manual recreation. Removed T3 and comparison-review panels remain only in the original files. Running processes and old agent sessions are not resumed by the import.
- If an import fails, Cate leaves the original files intact, reports the error and retries on the next launch.

### Security

- Use mutually authenticated encrypted connections with pinned device keys, immediate revocation and pairing-attempt limits.
- Updated bundled dependencies and strengthened workspace trust and process cleanup.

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
