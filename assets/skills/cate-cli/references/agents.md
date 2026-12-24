# Agents and terminal input

Contents: the loop, starting an agent, sending and waiting, reading answers,
typing into terminals.

`cate agent` starts coding agents (terminal CLIs such as Claude Code or
Codex) in their own panels, and observes and steers the live agent panels of
the workspace.

## The loop

```bash
id=$(cate agent start --agent codex --new-worktree fix-login "Fix the flaky login test")
cate agent wait "$id" --wait-timeout 60000   # repeat while it times out
cate agent read "$id"
cate agent send "$id" "Also add a regression test"
```

A long task needs several `cate agent wait` calls. After context compaction,
`cate agent list` finds the panel ids again.

## Starting an agent

`cate agent start` runs an agent CLI on a prompt in a new terminal panel near
yours and prints its panel id. `--panel <id>` runs it in that idle terminal
instead (one connected to yours, say): its shell is replaced; a terminal with
something running in it is refused with `terminal-busy`. `--agent <id>` picks
the CLI; `cate agent types` lists them and whether each can start here. The
agent works in your checkout, an existing worktree (`--worktree <id>`, from
`cate panel list --json`) or a new one (`--new-worktree <name>`), not both.
`--canvas <id>` places it on that canvas panel's canvas instead. `--title`
names the panel.

An agent that needs a person before it can take a prompt shows why as its
state in `cate agent list`:

- `agent-integration-needs-approval`: Cate's hooks must be approved in the
  agent's own terminal.
- `agent-integration-unconfirmed`: it does not say whether it runs the hooks;
  it may be showing a question.
- `agent-integration-off`: its Cate integration is off in Settings.
- `agent-outside-workspace`: it was started outside the workspace, where Cate
  installs no hooks.

Look with `cate terminal read --panel <id>` and tell the person.

## Sending and waiting

```bash
cate agent list                                       # live agent panels and their states
cate agent send <panel-id> "Please add the missing regression test"   # prints the prompt id
cate agent wait <panel-id> --wait-timeout 10000       # several ids work too
cate agent prompts <panel-id>                         # what is still queued, sending or failed
```

Panel ids may be unique prefixes. `cate agent wait` accepts 5000 to 60000
milliseconds and, with no ids, monitors every live agent panel. Check the
printed states before you wait again.

Send bounded prompts. `cate agent send` hands the prompt to the runtime and
prints its id at once, busy agent or not: the runtime types it once the agent
is at its prompt, after the prompts sent before it, one at a time. Do not
repeat a request whose outcome is uncertain before you looked at
`cate agent prompts`. The text of a failed prompt may still be in the agent's
input: read the screen with `cate terminal read` and tell the person.
`cate agent withdraw <panel-id> <prompt-id>` takes a queued or failed prompt
back and prints its text. `cate agent interrupt <panel-id>` stops the active
turn; use it only when the person wants that.

A terminal with no agent in it is refused with `no-agent-in-terminal`: start
one there with `cate agent start --panel <id>`, or type into it (below).

## Reading answers

`cate agent read <panel-id>` prints the latest user and assistant messages of
the conversation, from the agent CLI's own session store. Before the agent has
reported a session, use `cate terminal read` to see its screen instead.

## Typing into terminals

Needs Allow control (Settings, CLI). `cate terminal type` and
`cate terminal press` never guess their target: they need `--panel` or a
`cate panel set` selection. Read the screen first, then send:

```bash
cate panel set 1a2b3c4d
cate terminal read --lines 40
cate terminal type npm test          # no Enter appended
cate terminal press enter
```

`cate terminal press` takes key names: enter, tab, escape, backspace, space,
arrows, pageup/pagedown, home, end, ctrl-<letter>. Input goes to whatever
currently owns that terminal, including full-screen programs, so never send
keys until the panel id and current screen are verified.
