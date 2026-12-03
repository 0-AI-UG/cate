# Agents and terminal input

## Observe a live agent

```bash
cate agent list --json
cate agent read "$panel" --json
cate agent prompts "$panel" --json
cate agent wait --wait-timeout 10000 "$panel" --json
```

`read` shows the latest visible messages when the runtime has an authenticated
provider session and its transcript is available. `prompts` shows delivery
state separately. `wait` accepts multiple panel IDs. With no panel IDs it waits
for all live agents. Check `timedOut` and the reported agent states before
deciding whether to wait again. The timeout range is 5,000 to 60,000 milliseconds.

## Queue and manage a prompt

```bash
cate agent send "$panel" "$prompt"
cate agent prompts "$panel" --json
```

The returned prompt ID acknowledges that the runtime accepted the request into
its queue. Use `prompts` to check whether it is queued, sending, awaiting
consumption or failed. Check the queue before repeating a request whose outcome
is uncertain. If delivery failed, the input may still be in the agent's
terminal. Resolve that state with the user before sending another prompt.

Use `cate agent withdraw "$panel" "$prompt_id"` to withdraw a queued or failed
prompt when authorized. Use `cate agent interrupt "$panel"` when authorized to
interrupt the active turn.

## Send terminal input

```bash
cate terminal inspect --target "$panel" --json
cate terminal send --target "$panel" --text "$text" --json
```

Use `terminal send` when the user wants input delivered to the program that
currently owns the verified terminal. It sends the supplied text as-is. Check
the confirmed byte count and any error before retrying. Use `agent send` for
prompts that belong in the agent queue.
