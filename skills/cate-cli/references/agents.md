# Agents and terminal input

Contents: the loop, starting an agent, sending to an agent, waiting and
reading, when a prompt does not go out, typing into terminals.

`cate agent` starts coding agents (terminal CLIs such as Claude Code or
Codex) in their own panels, and prompts and reads the live agent panels of
the workspace.

## The loop

```bash
id=$(cate agent start --agent codex --new-worktree fix-login "Fix the flaky login test")
cate agent wait "$id" --wait-timeout 60000   # repeat while it exits 1 (timed out)
cate agent read "$id"
cate agent send "$id" "Also add a regression test"
```

After context compaction, `cate agent list` finds the panel ids again.

## Starting an agent

`start` runs an agent on a prompt in a new terminal panel next to yours and
prints its panel id. `cate agent types` lists the agent CLIs for `--agent`.

- **Where it works:** your checkout, an existing worktree (`--worktree <id>`,
  from `cate panel list --json`) or a new one (`--new-worktree <name>`).
- **Where it shows:** `--canvas <id>` picks a canvas panel. `--panel <id>`
  runs it in that idle terminal and replaces its shell; a terminal with
  something running is refused with `terminal-busy`.
- **Title:** `--title` is permanent; without it the agent's session names the
  panel.

## Sending to an agent

`send` does **not** steer an agent that is working. It queues: the agent does
not see the prompt until its current turn is over, which can take many
minutes, and then runs it as a turn of its own. Choose on purpose:

| You want | Use |
|---|---|
| Give it the next task, or a follow-up | `cate agent send <id> "..."` |
| Correct, redirect or stop what it does now | `cate agent send <id> --now "..."` |
| Only stop it | `cate agent interrupt <id>` |

```bash
cate agent send 1a2b3c4d "Then update the docs"
cate agent send 1a2b3c4d --now "Stop: use the v2 API, not v1"
```

`--now` interrupts the turn, which ends the command it is running, and goes
before everything queued; queued prompts stay and run after it. It also
dismisses a permission question without allowing it. Do not use it for a
follow-up, or on an agent that is working for someone else.

`send` prints the prompt id, and on stderr what became of it: `sent`,
`queued` (not seen yet) or `interrupting`. With `--json` that is `state`.
Never report a queued prompt as being worked on.

Queued prompts go out in order, one per turn, together with those of other
agents. `cate agent withdraw <panel-id> <prompt-id>` takes one back and prints
its text.

## Waiting and reading

`wait` returns once every listed agent is done and all prompts sent to it went
out, or when only a person can go on. It takes several ids (default: every
live agent) and `--wait-timeout` from 5000 to 60000 ms, and exits 1 when that
passed: a long task needs several calls.

`read` prints the conversation's user and assistant messages, then the prompts
that did not go out yet. With `--json`:

```
{ panelId, title, agentId, agentName, state, canReceivePrompt, session,
  messages: [{ role, text, createdAt }],
  prompts: [{ id, text, state, now, error }] }
```

`agent list` shows the same prompts by state. `no-agent-session` means the
agent has not reported a session yet: look with `cate terminal read`.

## When a prompt does not go out

An agent that needs a person says why as its STATE in `list` (`blocked` with
`--json`; `agent-asks` for an approval or a question), and `wait` returns. The error says what to do; look with
`cate terminal read --panel <id>`, and tell the person. Prompts it can still
take stay queued.

A prompt is `failed` (`agent-prompt-not-taken`) when it was typed but no turn
started, usually because a dialog took the Enter. Its text may still be in the
agent's input, so everything behind it waits. Tell the person; withdraw it
only once its text is out of the input.

`no-agent-in-terminal`: start one there with `cate agent start --panel <id>`,
or type into the terminal.

## Typing into terminals

For terminals without an agent. `type` and `press` need `--panel` or a
`cate panel set` selection. Read the screen first: input goes to whatever runs
there, including full-screen programs.

```bash
cate terminal read --panel 1a2b3c4d --lines 40
cate terminal type --panel 1a2b3c4d npm test     # no Enter appended
cate terminal press --panel 1a2b3c4d enter
```

`press` takes enter, tab, escape, backspace, space, arrows, pageup, pagedown,
home, end and ctrl-<letter>.
