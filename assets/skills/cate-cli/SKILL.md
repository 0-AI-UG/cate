---
name: cate-cli
description: Use the Cate workspace CLI from a Cate terminal to inspect panels or terminals and work with live agent conversations and prompts.
---

# Cate CLI

`cate` connects to the current workspace runtime using the `CATE_SOCKET` and
`CATE_TOKEN` inherited by its terminal. Use the CLI from that terminal. Keep the
token private. If a command is denied, tell the user which operation and
permission the runtime reported.

Run `cate --help` or `cate <group> <command> --help` for the installed version's
syntax. `cate version --json` reports the local CLI version and protocol
compatibility without connecting. Put `--json` after the subcommand for
structured output.

## Find the target panel

```bash
cate panels list --json
cate panels get --target "$panel" --json
cate terminal inspect --target "$panel" --json
```

Use a full panel ID or an unambiguous prefix. Pass the `next` value from a
panel-list page to `cate panels list --after "$next" --json` to continue.
Terminal inspection reports the panel, session and process metadata.

Prefer an explicit `--target` for each terminal command. To set a selection for
this caller, use `cate panels target --target "$panel"`. Inspect it with
`cate panels current --json` and clear it with `cate panels target --clear`.

## Work with agents and terminals

Read [Agents and terminal input](references/agents.md) for the live agent list,
conversation reads, prompt delivery, waiting and terminal input. Agent commands
use a panel ID or unique prefix as a positional argument. Commands that take
one agent panel also accept `--panel`.
