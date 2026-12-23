---
name: cate-cli
description: Read this skill before the first `cate` command, the CLI on PATH in every Cate terminal (CATE_SOCKET and CATE_TOKEN are set) that drives the workspace the terminal belongs to. Use it whenever a task in a Cate terminal needs Cate itself, even if the person never mentions the CLI, such as looking at, testing or signing in to a web page in Cate's browser panel, taking a screenshot, reading or typing into another terminal, opening a file or panel for the person, starting other coding agents in their own panels or worktrees and waiting for their answers, or recording findings in a Review panel. It covers targeting panels, CLI permissions, and the browser and agent workflows. It is not for working on Cate's own source code, and not for theming Cate, which has the cate-theme skill.
---

# Cate CLI

`cate` talks to the workspace's runtime over the local socket named by
`CATE_SOCKET`, authenticated by `CATE_TOKEN`, a per-terminal token that also
names the calling panel. It works the same when the workspace lives on
another machine. If either variable is missing, `cate` exits 3 and says so:
you are not in a Cate terminal, so this skill does not apply.

## Reference files

Read the one for your task before its first command:

- `references/browser.md`: the browser panel. Snapshots and element ids,
  clicking and typing, tabs, uploads, dialogs, saved logins and sign-ups,
  console and network logs, screenshots.
- `references/agents.md`: starting other coding agents, sending them
  prompts, waiting for and reading their answers, and typing into terminals
  that have no agent.

Panels, terminals, editors and Review panels are covered below.

## Permissions

The workspace's Settings → CLI has the master switch "Command-line control
(cate CLI)", which every call needs, and "Allow control", which every call
that acts (creates, types, clicks, opens, starts or prompts) needs on top.
Using saved browser passwords is a separate opt-in, off by default. A denied
call fails with an error naming the setting: tell the person which one to
turn on instead of working around it.

## Help, output and exit codes

The CLI's own help is the reference for exact syntax. Check it before
guessing a flag:

```bash
cate --help                  # command groups and global flags
cate panel --help            # the commands of one group (or just: cate panel)
cate browser click --help    # one command: arguments, flags and defaults
```

A mistyped command suggests the closest one. Lists print as aligned tables,
other results as `key  value` lines, structured reports as indented JSON.
Add `--json` to any command when you parse the result or need full ids.
Every error says what to do next.

Exit codes: 0 ok, 1 the call failed, 2 usage error (Cate was not contacted),
3 not connected to Cate.

## Panels and targets

```bash
cate panel list
```

```
   ID        TYPE      TITLE
*  1a2b3c4d  terminal  zsh
   5e6f7a8b  browser   https://example.com
```

`*` marks the focused panel. Ids are short; any unique prefix works, and
`--json` gives full ids and each panel's `worktreeId`.

Session commands (`browser`, `terminal`, and `editor active`) act on, in
order: `--panel <id>` (one command only), the panel you selected for this
terminal with `cate panel set <id>`, or Cate's automatic choice (the calling panel's group, then the panel active in the
most recently used window, then the only panel of that type). The selection
belongs to your terminal, so other agents keep their own:

```bash
cate panel set 5e6f7a8b
cate panel current
cate panel clear             # back to the automatic choice
```

A command refuses a selected panel of the wrong type instead of acting on
another one. If the selected panel was closed, select another.
`terminal type` and `terminal press` never guess: they need `--panel` or a
selection. An empty `--panel` value is a usage error.

`panel close`, `panel set` and the single-agent commands (`agent read`,
`send`, `withdraw`, `interrupt`) require an explicit panel id, as a positional
argument or `--panel <id>`; they do not use the selected panel. `agent wait`
accepts several positional ids and defaults to all live agents. `panel list`
and `agent list` list the workspace's panels and agents.

`panel title` renames the calling panel unless you pass `--panel <id>`;
`panel set` does not change that default. `panel create`, `editor open` and
`agent start` create or reuse panels rather than targeting a selected panel.

There is no `panel focus`: focus belongs to each person's window, not to the
workspace.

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
not sent to you; read it with `note list`. When your own context flows to
another terminal, the block names it and how to hand work to it; that is never
done for you.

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

Typing into a terminal is in `references/agents.md`.

## Review panels

Review panels show recorded agent edits grouped by commit, plus uncommitted
edits. They capture what agents reported, not today's Git diff. Use the Review
UI to select sources and start a reviewer in a terminal; findings stay in that
agent's conversation. There are no dedicated Review CLI commands.

Use `cate agent read / send / wait` to collaborate with reviewers. For repository
diffs, staging, commits and pull requests, use `git` and `gh` directly.

## Versions and serving

`cate version` prints the API version the runtime speaks; `cate --version`
the CLI's own. `cate serve [<path>] [--connect]` is for the person: it starts
a workspace with network access on and prints a pairing QR code, so another
device can open it.
