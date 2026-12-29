const tracked = new Set([
  "session.created", "session.status", "session.error", "session.compacted",
  "permission.asked", "permission.replied", "question.asked", "question.replied",
  "question.rejected",
]);

// What it asks the person is the terminal's to answer.
const asks = /^(permission|question)\./;

function loopbackOrigin(serverUrl) {
  if (serverUrl?.protocol !== "http:" || serverUrl.username || serverUrl.password) return;
  if (["127.0.0.1", "localhost", "[::1]"].includes(serverUrl.hostname)) return serverUrl.origin;
}

// How a command exited, and the lines an edit changed.
function endedMetadata(metadata) {
  const exit = typeof metadata?.exit === "number" ? metadata.exit : undefined;
  const diff = typeof metadata?.diff === "string" && fits(metadata.diff, MAX_EDIT_BYTES / 2)
    ? metadata.diff : undefined;
  return exit === undefined && diff === undefined ? undefined : { exit, diff };
}

export const CateHookBridge = async ({ client, serverUrl, directory }) => {
  if (!enabled) return {};
  // A sub-agent's session and the one the person sees.
  const childSessions = new Map();
  const origin = loopbackOrigin(serverUrl);
  let currentSession;
  let legacyStatus = false;
  let observation;
  let context;
  const runningCalls = new Set();

  async function queryActive(sessionID) {
    try {
      // Reuse OpenCode's project-scoped client, including its in-process fetch
      // when it has no listener. The pinned SDK accepts an explicit GET route.
      const result = await client.session.status({
        baseUrl: origin,
        url: "/api/session/active",
        redirect: "error",
        signal: AbortSignal.timeout(750),
      });
      const active = result.data?.data;
      if (result.response?.status === 200 && active && Object.getPrototypeOf(active) === Object.prototype
          && Object.values(active).every(status => status?.type === "running")) {
        return Object.hasOwn(active, sessionID);
      }
    } catch {
      // A failed query supplies no execution state.
    }
  }

  async function observe(run) {
    let running = false;
    let failures = 0;
    try {
      while (observation === run) {
        const request = run.request;
        const active = await queryActive(run.sessionID);
        if (observation !== run) return;
        if (active === undefined) {
          if (++failures === 3) return;
        } else {
          failures = 0;
          if (active !== running) {
            running = active;
            await post({
              type: "session.v2.activity",
              sessionID: run.sessionID,
              status: active ? "running" : "idle",
            });
          }
          if (!active && request === run.request) return;
        }
        await new Promise(resolve => setTimeout(resolve, 100).unref?.());
      }
    } finally {
      if (observation === run) observation = undefined;
    }
  }

  return {
    async "chat.message"({ sessionID }, { message, parts }) {
      if (childSessions.has(sessionID) || (currentSession && sessionID !== currentSession)) return;
      context = undefined;
      const [part] = parts;
      if (message.role !== "user" || message.sessionID !== sessionID
          || parts.length !== 1 || part.type !== "text" || part.synthetic || part.ignored
          || typeof part.text !== "string" || Buffer.byteLength(part.text) > 4096) return;
      const pending = { sessionID, text: undefined };
      context = pending;
      pending.text = promptContext(
        await post({ type: "cate.prompt.submit", sessionID, prompt: part.text }, true));
    },
    // Every model request of the turn gets it: OpenCode does not store it.
    async "experimental.chat.system.transform"({ sessionID }, { system }) {
      if (context?.text && context.sessionID === sessionID) system.push(context.text);
    },
    async event({ event }) {
      const type = event?.type;
      const props = event?.properties ?? {};
      // Of a message's updates only an abort says something.
      const aborted = type === "message.updated" ? props.info?.error : undefined;
      if (type === "message.updated" && aborted?.name !== "MessageAbortedError") return;
      let sessionID = props.sessionID ?? (aborted ? props.info.sessionID : props.info?.id)
        ?? (type === "message.part.updated" ? props.part?.sessionID : undefined);
      if (!sessionID) return;
      if (type === "session.created") {
        if (props.info?.parentID) {
          childSessions.set(sessionID, childSessions.get(props.info.parentID) ?? props.info.parentID);
        } else if (currentSession !== sessionID) {
          currentSession = sessionID;
          legacyStatus = false;
          observation = undefined;
          context = undefined;
        }
      }
      const parentSessionID = childSessions.get(sessionID);
      const fromSubagent = parentSessionID !== undefined;
      if (type === "message.part.updated") {
        const part = props.part;
        const status = part?.state?.status;
        if (part?.sessionID !== sessionID) return;
        if (part.type === "compaction") {
          if (!parentSessionID) await post({ type, sessionID, part: { type: part.type } });
          return;
        }
        if (part.type !== "tool" || typeof part.tool !== "string" || typeof part.callID !== "string") return;
        const ended = status === "completed" || status === "error";
        // A running call is told once.
        const started = status === "running" && !runningCalls.has(part.callID);
        if (started) runningCalls.add(part.callID);
        if (ended) runningCalls.delete(part.callID);
        if (!ended && !started) return;
        // A chat step: its name, what it worked on and how it ended. It
        // also asks the runtime to look at what changed (cate-engine
        // agent_edits capture), which a failed call can have done too.
        await post({ type, sessionID, parentSessionID, directory, part: {
          type: part.type, tool: part.tool.slice(0, 64), callID: part.callID, sessionID: part.sessionID,
          state: {
            status, input: editInput(part.tool, part.state.input),
            output: ended ? stepOutput(part.state.output) : undefined,
            error: ended ? stepOutput(part.state.error) : undefined,
            metadata: ended ? endedMetadata(part.state.metadata) : undefined,
          },
        } });
        return;
      }
      if (parentSessionID) {
        if (!asks.test(type)) return;
        sessionID = parentSessionID;
      }
      if (type === "session.next.prompted" && origin && sessionID === currentSession && !legacyStatus) {
        if (observation) {
          observation.request++;
        } else {
          observation = { sessionID, request: 0 };
          void observe(observation);
        }
        return;
      }
      if (type === "session.status" && sessionID === currentSession) {
        legacyStatus = true;
        observation = undefined;
      }
      if (type === "session.status" && props.status?.type === "idle" && context?.sessionID === sessionID) {
        context = undefined;
      }
      if (aborted) {
        await post({ type, sessionID, error: { name: aborted.name } });
      } else if (tracked.has(type)) {
        // Whole, for a client that lets the person answer there, or cut.
        const whole = fits(props.metadata);
        await post({
          type, sessionID, status: props.status,
          permission: typeof props.permission === "string" ? props.permission.slice(0, 64) : undefined,
          metadata: whole ? props.metadata : stepInput(props.metadata),
          questions: typeof props.questions?.[0]?.question === "string"
            ? [{ question: props.questions[0].question.slice(0, 512) }] : undefined,
          cut: whole ? undefined : true,
          requestID: props.requestID ?? (type.endsWith(".asked") ? props.id : undefined),
          callID: props.tool?.callID,
          reply: props.reply,
          fromSubagent: fromSubagent ? true : undefined,
          error: props.error
            ? { name: props.error.name, data: { message: String(props.error.data?.message ?? "").slice(0, 512) } }
            : undefined,
        });
      }
    },
    async dispose() {
      observation = undefined;
      context = undefined;
    },
  };
};
