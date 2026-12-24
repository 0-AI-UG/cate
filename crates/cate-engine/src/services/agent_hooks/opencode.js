const tracked = new Set([
  "session.created", "session.status", "permission.asked", "permission.replied",
]);

function loopbackOrigin(serverUrl) {
  if (serverUrl?.protocol !== "http:" || serverUrl.username || serverUrl.password) return;
  if (["127.0.0.1", "localhost", "[::1]"].includes(serverUrl.hostname)) return serverUrl.origin;
}

// One report holds at most 1 MiB. Longer text is left out, and Review then
// names the file and its counted lines.
const fits = (state) => Buffer.byteLength(JSON.stringify(state)) <= 900 * 1024;

function lineCounts(diff) {
  if (!Number.isSafeInteger(diff?.additions) || !Number.isSafeInteger(diff.deletions)) return {};
  return { additions: diff.additions, deletions: diff.deletions };
}

// What a finished edit, write or apply_patch changed, for Review (cate-engine
// agent_edits capture). Undefined when the part does not say.
function editState({ tool, state }) {
  const { status, input = {}, output, metadata = {} } = state;
  const { filePath } = input;
  if (tool === "edit") {
    const { oldString, newString } = input;
    if (![filePath, oldString, newString].every(value => typeof value === "string")) return;
    const diff = metadata.filediff;
    const filediff = { file: diff?.file, ...lineCounts(diff) };
    const edit = { status, input: { filePath, oldString, newString }, metadata: { filediff } };
    if (oldString === "") {
      const success = "Edit applied successfully.";
      if (typeof diff?.file !== "string" || filediff.additions === undefined
          || typeof output !== "string"
          || (output !== success && !output.startsWith(success + "\n"))) return;
      edit.output = success;
    }
    return fits(edit) ? edit : { ...edit, input: { filePath } };
  }
  if (tool === "write") {
    if (typeof filePath !== "string" || typeof metadata.filepath !== "string") return;
    return { status, input: { filePath }, metadata: {
      filepath: metadata.filepath, exists: metadata.exists,
    } };
  }
  if (tool === "apply_patch" && Array.isArray(metadata.files)) {
    const files = metadata.files.map((file) => ({
      filePath: file.filePath, movePath: file.movePath, type: file.type, ...lineCounts(file),
      patch: file.type === "delete" ? file.patch ?? file.diff : undefined,
    }));
    const edit = { status, input: { patchText: input.patchText }, metadata: { files } };
    return fits(edit) ? edit : { status, input: {}, metadata: {
      files: files.map(file => ({ ...file, patch: undefined })),
    } };
  }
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
      const sessionID = props.sessionID ?? props.info?.id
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
      if (parentSessionID && type !== "message.part.updated") return;
      if (type === "message.part.updated") {
        const part = props.part;
        const status = part?.state?.status;
        if (part?.sessionID !== sessionID || part.type !== "tool" || typeof part.tool !== "string"
            || (status !== "completed" && status !== "error") || typeof part.callID !== "string") return;
        if (parentSessionID && status === "error") return;
        const edit = status === "completed" && typeof directory === "string"
          ? editState(part) : undefined;
        if (!edit) {
          // Any other finished tool, and a failed edit, is a chat step: its
          // name, what it worked on and whether it failed.
          await post({ type, sessionID, parentSessionID, directory, part: {
            type: part.type, tool: part.tool.slice(0, 64), callID: part.callID, sessionID: part.sessionID,
            state: { status: part.state.status, input: stepInput(part.state.input) },
          } });
          return;
        }
        await post({ type, sessionID, parentSessionID, directory, part: {
          type: part.type, tool: part.tool, callID: part.callID, sessionID: part.sessionID,
          state: edit,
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
      if (type === "session.status" && props.status?.type === "idle" && context?.sessionID === sessionID) {
        context = undefined;
      }
      if (tracked.has(type)) await post({ type, sessionID, status: props.status });
    },
    async dispose() {
      observation = undefined;
      context = undefined;
    },
  };
};
