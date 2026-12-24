import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { resolve } from "node:path";

export default function (pi) {
  if (!enabled) return;
  let turnId;
  let running = false;
  function send(event, ctx, fields = {}, capture = false) {
    return post({
      type: event.type,
      sessionId: ctx.sessionManager.getSessionId(),
      transcriptPath: ctx.sessionManager.getSessionFile?.(),
      leafId: running ? undefined : ctx.sessionManager.getLeafId?.(),
      turnId,
      reason: event.reason,
      ...fields,
    }, capture);
  }
  for (const kind of ["session_start", "session_shutdown", "session_tree"]) {
    pi.on(kind, (event, ctx) => {
      return send(event, ctx);
    });
  }
  pi.on("session_info_changed", send);
  pi.on("before_agent_start", async (event, ctx) => {
    running = true;
    turnId = randomUUID();
    const capture = event.messageType === "user" && typeof event.prompt === "string"
      && Buffer.byteLength(event.prompt) <= 4096; // MAX_PROMPT_BYTES
    const prompt = capture ? event.prompt : undefined;
    const reply = await send(event, ctx, { messageType: event.messageType, prompt }, capture);
    const context = promptContext(reply);
    if (context) return { message: { customType: "cate-context", content: context, display: false } };
  });
  pi.on("agent_settled", (event, ctx) => {
    running = false;
    const sent = send(event, ctx, { aborted: event.aborted });
    turnId = undefined;
    return sent;
  });
  pi.on("session_before_compact", (event, ctx) => {
    turnId ??= randomUUID();
    return send(event, ctx);
  });
  for (const kind of ["session_compact", "session_compact_failed"]) {
    pi.on(kind, (event, ctx) => {
      if (event.reason === "manual") {
        running = false;
      }
      const sent = send(event, ctx);
      if (event.reason === "manual") turnId = undefined;
      return sent;
    });
  }
  pi.on("ui_prompt_start", send);
  pi.on("ui_prompt_end", (event, ctx) => {
    const idle = ctx.isIdle();
    return send(event, ctx, { idle });
  });
  const calls = new Map();
  pi.on("tool_execution_start", (event, ctx) => {
    calls.set(event.toolCallId, { input: stepInput(event.args), edit: editInput(event, ctx) });
  });
  pi.on("tool_execution_end", (event, ctx) => {
    const call = calls.get(event.toolCallId);
    calls.delete(event.toolCallId);
    return send(event, ctx, {
      toolName: typeof event.toolName === "string" ? event.toolName.slice(0, 64) : undefined,
      toolCallId: typeof event.toolCallId === "string" ? event.toolCallId.slice(0, 128) : undefined,
      cwd: ctx.cwd,
      input: call?.input,
      edit: call?.edit,
      isError: event.isError === true,
    });
  });
}

// The arguments of a built-in edit or write, for Review (cate-engine
// agent_edits capture). One report holds at most 1 MiB, so longer arguments
// send the path alone.
function editInput(event, ctx) {
  const args = event.args;
  if (!args || typeof args.path !== "string" || args.path.length > 512) return undefined;
  const fits = (value) => Buffer.byteLength(JSON.stringify(value)) <= 900 * 1024;
  if (event.toolName === "edit") {
    const edits = Array.isArray(args.edits) ? args.edits : [args];
    const pairs = edits.map(({ oldText, newText }) => ({ oldText, newText }));
    const complete = pairs.every(pair => typeof pair.oldText === "string"
      && typeof pair.newText === "string");
    return complete && fits(pairs) ? { path: args.path, edits: pairs } : { path: args.path };
  }
  if (event.toolName === "write") {
    let existed;
    try { existed = existsSync(resolve(ctx.cwd, args.path)); } catch { return undefined; }
    return typeof args.content === "string" && fits(args.content)
      ? { path: args.path, existed, content: args.content }
      : { path: args.path, existed };
  }
  return undefined;
}
