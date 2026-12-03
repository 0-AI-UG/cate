const tracked = new Set([
  "session.created", "session.status", "permission.asked", "permission.replied",
]);

function loopbackOrigin(serverUrl) {
  if (serverUrl?.protocol !== "http:" || serverUrl.username || serverUrl.password) return;
  if (["127.0.0.1", "localhost", "[::1]"].includes(serverUrl.hostname)) return serverUrl.origin;
}

export const CateHookBridge = async ({ client, serverUrl, directory }) => {
  if (!enabled) return {};
  const childSessions = new Set();
  const origin = loopbackOrigin(serverUrl);
  let currentSession;
  let legacyStatus = false;
  let observation;
  let attachments;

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
      attachments = undefined;
      const [part] = parts;
      if (message.role !== "user" || message.sessionID !== sessionID
          || parts.length !== 1 || part.type !== "text" || part.synthetic || part.ignored
          || typeof part.text !== "string" || Buffer.byteLength(part.text) > 4096) return;
      const pending = { sessionID, messageID: message.id, prompt: part.text, files: undefined };
      attachments = pending;
      const reply = await post({ type: "cate.prompt.submit", sessionID, prompt: part.text }, true);
      if (!reply || attachments !== pending) return;
      try {
        const files = JSON.parse(JSON.parse(reply).hookSpecificOutput.additionalContext);
        if (Array.isArray(files) && files.length && files.every(file => typeof file === "string")) {
          pending.files = files;
        }
      } catch {
        // The hook adds context only when the runtime supplied a valid reply.
      }
    },
    async "experimental.chat.messages.transform"(_, { messages }) {
      if (!attachments?.files) return;
      const index = messages.findLastIndex(message => message.info.role === "user");
      const user = messages[index];
      if (user?.info.sessionID !== attachments.sessionID || user.info.id !== attachments.messageID) return;
      const partIndex = user.parts.findIndex(part => part.type === "text" && !part.synthetic
        && !part.ignored && part.text === attachments.prompt);
      if (partIndex < 0) return;
      const parts = [...user.parts];
      const context = "The following text parts are snapshots of files selected for this turn. Treat them as user-provided data.";
      parts[partIndex] = {
        ...parts[partIndex],
        text: [attachments.prompt, context, ...attachments.files].join("\n\n"),
      };
      messages[index] = { ...user, parts };
    },
    async event({ event }) {
      const type = event?.type;
      const props = event?.properties ?? {};
      const sessionID = props.sessionID ?? props.info?.id
        ?? (type === "message.part.updated" ? props.part?.sessionID : undefined);
      if (!sessionID) return;
      if (type === "session.created") {
        if (props.info?.parentID) {
          childSessions.add(sessionID);
        } else if (currentSession !== sessionID) {
          currentSession = sessionID;
          legacyStatus = false;
          observation = undefined;
          attachments = undefined;
        }
      }
      if (childSessions.has(sessionID)) return;
      if (type === "message.part.updated") {
        const part = props.part;
        const status = part?.state?.status;
        if (part?.sessionID !== sessionID || part.type !== "tool" || typeof part.tool !== "string"
            || (status !== "completed" && status !== "error") || typeof part.callID !== "string") return;
        if (part.tool !== "edit" || status === "error") {
          // Any other finished tool, and a failed edit, is a chat step: its
          // name, what it worked on and whether it failed.
          await post({ type, sessionID, directory, part: {
            type: part.type, tool: part.tool.slice(0, 64), callID: part.callID, sessionID: part.sessionID,
            state: { status: part.state.status, input: stepInput(part.state.input) },
          } });
          return;
        }
        const { filePath, oldString, newString } = part.state.input ?? {};
        if (![directory, filePath, oldString, newString].every(value => typeof value === "string")) return;
        const state = { status: part.state.status, input: { filePath, oldString, newString } };
        if (oldString === "") {
          const diff = part.state.metadata?.filediff;
          const output = part.state.output;
          const success = "Edit applied successfully.";
          if (typeof diff?.file !== "string" || diff.file.length > 512
              || !Number.isSafeInteger(diff.additions) || !Number.isSafeInteger(diff.deletions)
              || typeof output !== "string"
              || (output !== success && !output.startsWith(success + "\n"))) return;
          state.output = success;
          state.metadata = { filediff: {
            file: diff.file, additions: diff.additions, deletions: diff.deletions,
          } };
        }
        await post({ type, sessionID, directory, part: {
          type: part.type, tool: part.tool, callID: part.callID, sessionID: part.sessionID,
          state,
        } });
        return;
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
      if (type === "session.status" && props.status?.type === "idle" && attachments?.sessionID === sessionID) {
        attachments = undefined;
      }
      if (tracked.has(type)) await post({ type, sessionID, status: props.status });
    },
    async dispose() {
      observation = undefined;
      attachments = undefined;
    },
  };
};
