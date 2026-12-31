---
name: cate-cli
description: Read this skill before the first `cate` command, the CLI on PATH in every Cate terminal (CATE_SOCKET and CATE_TOKEN are set) that drives the workspace the terminal belongs to. Use it whenever a task in a Cate terminal needs Cate itself, even if the person never mentions the CLI, such as looking at, testing or signing in to a web page in Cate's browser panel, taking a screenshot, reading or typing into another terminal, opening a file or panel for the person, starting other coding agents in their own panels or worktrees and waiting for their answers, or recording findings in a Review panel. It covers targeting panels, CLI permissions, and the browser and agent workflows. It is not for working on Cate's own source code, and not for theming Cate, which has the cate-theme skill.
---

# Cate CLI

`cate` drives the Cate workspace this terminal belongs to, also when the
workspace lives on another machine. Exit code 3 means you are not in a Cate
terminal, so this skill does not apply.

## Reference files

Read the one for your task before its first command:

- `references/browser.md`: looking at and using web pages, logins, console and
  network logs, screenshots.
- `references/agents.md`: starting, prompting and reading other coding agents,
  and typing into terminals.

## Permissions

Settings → Agents has the switch "Agents can control Cate", which every call
needs, and two more that are off by default: "Agents can use saved passwords",
which `cate browser login` and `signup` need on top, and "Agents can send
notifications", which `cate notify` needs on top. A denied
call fails with an error naming the setting: tell the person which one to
turn on instead of working around it.

## Help, output and exit codes

Check the CLI's own help before guessing a flag: `cate --help`,
`cate panel --help`, `cate browser click --help`. Add `--json` when you parse a
result or need full ids. Errors say what to do next.

Exit codes: 0 ok, 1 the call failed, 2 usage error, 3 not connected to Cate.

## Telling the person

```bash
cate notify "The staging server is down, so the last tests wait"
cate notify --title "Build" "The release build failed"
```

Use it for something the person should know now while your work goes on. Not at
the end of a turn: Cate tells them that by itself. It shows when their
notification settings and focus allow, and takes no reply.

## Panels and targets

```bash
cate panel list
```

```
   ID        TYPE      TITLE
*  1a2b3c4d  terminal  zsh
   5e6f7a8b  browser   https://example.com
```

`*` marks the focused panel. Any unique id prefix works; `--json` adds each
panel's `worktreeId`.

Which panel a command acts on:

- `browser` commands, `terminal read` and `editor active`: `--panel <id>`, else
  the panel you selected, else Cate's automatic choice, which prefers panels
  next to yours.
- `terminal type` and `terminal press`: `--panel` or your selection, never a
  guess.
- `panel close` and the `agent` commands for one agent: always an explicit id.
- `panel title`: your own panel, unless you pass `--panel`.

```bash
cate panel set 5e6f7a8b      # select for this terminal only
cate panel current
cate panel clear             # back to the automatic choice
```

There is no command to focus a panel: focus belongs to each person's window.

## Panels and editors

```bash
cate panel create browser https://example.com   # the URL is optional
cate panel create editor --file app.tsx
cate panel create terminal
cate panel create canvas
cate panel title "API tests"             # rename the calling panel (or --panel <id>)
cate panel close <id>                    # fails with dirty on unsaved work or a running program
cate panel close <id> --discard          # drops unsaved work, stops the program
cate editor open src/app.tsx:42          # reuses an editor that already shows the file
cate editor active                       # which file the target editor shows
```

`panel create` and `editor open` print the new panel's short id. New panels
open next to the calling terminal. Only pass `--discard` when the person
agreed to lose that work.

## Canvas areas, notes and skills

A canvas can be divided into areas: titled regions, each optionally bound to a
worktree. Notes are short texts on the canvas that people use for instructions,
decisions and open questions. A skill on the canvas stands for a folder in
`.cate/skills/`.

People draw lines on the canvas along which context flows to you. With your
prompts you then get a `<cate-context>` block: the notes, the skills
with the SKILL.md to read, the conversations of other agents, the files a
review lists, a browser's open tabs. A cut or short
entry names the command that reads the rest. A note that has no line to you is
not sent to you; read it with `note list`. A line only carries context: one
from you to another terminal hands it no work.

```bash
cate canvas area list                    # * marks the area you are in
cate canvas note list                    # every note on your canvas
cate canvas note add "Auth now goes through middleware/auth.ts"
cate canvas note edit <id> "New text"    # ids from note list, unique prefixes work
cate canvas note remove <id>
cate canvas skill list                   # every skill on your canvas
cate canvas skill add <name>             # one installed in this workspace
cate canvas skill remove <id>            # off the canvas, still installed
```

A note or skill you add lands next to your terminal; a note is signed with your
panel's title. It reaches other agents only once a person draws a line from it. Add a
note for a decision or finding people should keep in mind; do not narrate routine progress in notes.

## Reading terminals

```bash
cate terminal read --lines 40            # another terminal's screen
```

## Review panels

Review panels show the edits agents recorded, not today's Git diff. They have
no commands of their own: talk to a reviewer with `cate agent read` and `send`,
and use `git` and `gh` for diffs, commits and pull requests.
