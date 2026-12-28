import { randomUUID } from "node:crypto";

export default function (pi) {
  if (!enabled) return;
  // An agent this one started runs as a Pi of its own under it: it reports
  // the tools it ran, and never takes the terminal's session.
  const root = process.env.CATE_PI_ROOT;
  const started = root !== undefined && root !== String(process.pid);
  if (!started) process.env.CATE_PI_ROOT = String(process.pid);
  let turnId;
  let running = false;
  let failure;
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
  const calls = new Map();
  pi.on("tool_execution_start", (event, ctx) => {
    calls.set(event.toolCallId, stepInput(event.args));
    if (started) return;
    return send(event, ctx, {
      toolName: typeof event.toolName === "string" ? event.toolName.slice(0, 64) : undefined,
      toolCallId: typeof event.toolCallId === "string" ? event.toolCallId.slice(0, 128) : undefined,
      input: stepInput(event.args),
    });
  });
  // The text of a result's or a message's content, its end.
  const texts = (content) => (Array.isArray(content) ? content : [])
    .filter((block) => block?.type === "text")
    .map((block) => ({ type: "text", text: String(block.text).slice(-4000) }));
  // What the agents of a `subagent` call said and did, as far as a chat shows.
  const agentsOf = (results) => ({ results: (Array.isArray(results) ? results : []).map((result) => ({
    agent: result.agent,
    task: typeof result.task === "string" ? result.task.slice(0, 4000) : undefined,
    exitCode: result.exitCode,
    stopReason: result.stopReason,
    messages: (result.messages ?? []).slice(-100).flatMap((message) => {
      if (message.role === "toolResult") {
        return [{ role: message.role, timestamp: message.timestamp, toolCallId: message.toolCallId,
          isError: message.isError, content: texts(message.content) }];
      }
      if (message.role !== "assistant" || !Array.isArray(message.content)) return [];
      const content = message.content.flatMap((block) => block?.type === "text" ? texts([block])
        : block?.type === "toolCall"
          ? [{ type: "toolCall", id: block.id, name: block.name, arguments: stepInput(block.arguments) }]
          : []);
      return content.length ? [{ role: message.role, timestamp: message.timestamp, content }] : [];
    }),
  })) });
  pi.on("tool_execution_end", (event, ctx) => {
    const input = calls.get(event.toolCallId);
    calls.delete(event.toolCallId);
    return send(event, ctx, {
      toolName: typeof event.toolName === "string" ? event.toolName.slice(0, 64) : undefined,
      toolCallId: typeof event.toolCallId === "string" ? event.toolCallId.slice(0, 128) : undefined,
      cwd: ctx.cwd,
      input,
      result: {
        content: texts(event.result?.content),
        details: event.toolName === "subagent" ? agentsOf(event.result?.details?.results) : undefined,
      },
      isError: event.isError === true,
    });
  });
  if (started) return;
  // A running `subagent` call reports its agents, at most once a second.
  const progress = new Map();
  pi.on("tool_execution_update", (event, ctx) => {
    const results = event.partialResult?.details?.results;
    if (event.toolName !== "subagent" || !Array.isArray(results)) return;
    const own = progress.get(event.toolCallId) ?? {};
    progress.set(event.toolCallId, own);
    own.results = results;
    own.timer ??= setTimeout(() => {
      own.timer = undefined;
      if (!calls.has(event.toolCallId)) return progress.delete(event.toolCallId);
      send(event, ctx, {
        toolCallId: String(event.toolCallId).slice(0, 128),
        details: agentsOf(own.results),
      });
    }, 1000);
    own.timer.unref?.();
  });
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
  pi.on("agent_end", (event) => {
    const last = event.messages?.findLast?.((message) => message.role === "assistant");
    failure = last?.stopReason === "error"
      ? String(last.errorMessage || "The request failed.").slice(0, 512) : undefined;
  });
  pi.on("agent_settled", (event, ctx) => {
    running = false;
    const sent = send(event, ctx, { aborted: event.aborted, error: failure });
    failure = undefined;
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
      const sent = send(event, ctx, {
        aborted: event.aborted,
        error: event.aborted ? undefined : event.errorMessage?.slice?.(0, 512),
      });
      if (event.reason === "manual") turnId = undefined;
      return sent;
    });
  }
  pi.on("ui_prompt_start", (event, ctx) =>
    send(event, ctx, { title: typeof event.title === "string" ? event.title.slice(0, 512) : undefined }));
  pi.on("ui_prompt_end", (event, ctx) => {
    const idle = ctx.isIdle();
    return send(event, ctx, { idle });
  });
}
