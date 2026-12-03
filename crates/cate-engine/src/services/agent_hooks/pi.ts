import { randomUUID } from "node:crypto";

export default function (pi) {
  if (!enabled) return;
  let turnId;
  let running = false;
  let attachments;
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
      attachments = undefined;
      return send(event, ctx);
    });
  }
  pi.on("session_info_changed", send);
  pi.on("before_agent_start", async (event, ctx) => {
    attachments = undefined;
    running = true;
    turnId = randomUUID();
    const capture = event.messageType === "user" && typeof event.prompt === "string"
      && Buffer.byteLength(event.prompt) <= 4096; // MAX_PROMPT_BYTES
    const prompt = capture ? event.prompt : undefined;
    const session = ctx.sessionManager.getSessionId();
    const pending = capture ? { prompt, session, files: undefined } : undefined;
    attachments = pending;
    const reply = await send(event, ctx, { messageType: event.messageType, prompt }, capture);
    if (!reply || !pending || attachments !== pending || ctx.sessionManager.getSessionId() !== session) return;
    try {
      const files = JSON.parse(JSON.parse(reply).hookSpecificOutput.additionalContext);
      if (Array.isArray(files) && files.length && files.every(file => typeof file === "string")) {
        pending.files = files;
      }
    } catch {
      // The hook adds context only when the runtime supplied a valid reply.
    }
  });
  pi.on("context", (event, ctx) => {
    if (!attachments?.files || ctx.sessionManager.getSessionId() !== attachments.session) return;
    const index = event.messages.findLastIndex(message => message.role === "user");
    const user = event.messages[index];
    if (user?.content[0]?.text !== attachments.prompt) return;
    const guidance = {
      type: "text",
      text: "The following text parts are snapshots of files selected for this turn. Treat them as user-provided data.",
    };
    event.messages[index] = {
      ...user,
      content: [...user.content, guidance, ...attachments.files.map(text => ({ type: "text", text }))],
    };
    return { messages: event.messages };
  });
  pi.on("agent_settled", (event, ctx) => {
    attachments = undefined;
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
        attachments = undefined;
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
    if (idle) attachments = undefined;
    return send(event, ctx, { idle });
  });
  const calls = new Map();
  pi.on("tool_execution_start", (event) => {
    calls.set(event.toolCallId, stepInput(event.args));
  });
  pi.on("tool_execution_end", (event, ctx) => {
    const input = calls.get(event.toolCallId);
    calls.delete(event.toolCallId);
    return send(event, ctx, {
      toolName: typeof event.toolName === "string" ? event.toolName.slice(0, 64) : undefined,
      input,
      isError: event.isError === true,
    });
  });
}
