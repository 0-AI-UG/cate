import { spawn } from "node:child_process";

// An agent Cate started names itself; one typed into a shell names none.
const enabled = [undefined, "", provider].includes(process.env.CATE_AGENT_PROVIDER)
  && Boolean(process.env.CATE_SOCKET && process.env.CATE_TOKEN);
let delivery = Promise.resolve();

function run(payload, capture) {
  return new Promise(resolve => {
    const child = spawn(bridge, ["agent-hook"], {
      env: { ...process.env, CATE_HOOK_PROVIDER: provider },
      stdio: ["pipe", capture ? "pipe" : "ignore", "ignore"],
    });
    const chunks = [];
    let bytes = 0;
    const limit = 1024 * 1024; // MAX_CONTROL_BYTES
    if (capture) child.stdout.on("data", chunk => {
      bytes += chunk.length;
      if (bytes > limit) child.kill();
      else chunks.push(chunk);
    });
    const timer = setTimeout(() => child.kill(), 5000);
    child.once("error", () => {
      clearTimeout(timer);
      resolve([true]);
    });
    child.once("close", code => {
      clearTimeout(timer);
      resolve([code === 0, capture && code === 0 && bytes <= limit
        ? Buffer.concat(chunks).toString("utf8")
        : undefined]);
    });
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(payload));
  });
}

function post(payload, capture = false) {
  if (!enabled) return delivery;
  // Again when it did not get through: a lost post would leave the agent's
  // state wrong.
  delivery = delivery.then(async () => {
    for (let attempt = 0; attempt < 3; attempt++) {
      const [ok, reply] = await run(payload, capture);
      if (ok) return reply;
    }
  }).catch(() => {});
  return delivery;
}

// The context the runtime answered for a prompt, if any.
function promptContext(reply) {
  try {
    const context = JSON.parse(reply).hookSpecificOutput.additionalContext;
    return typeof context === "string" && context ? context : undefined;
  } catch {
    // The hook adds context only when the runtime supplied a valid reply.
  }
}

// What a chat step names (cate-model SUBJECT_FIELDS), each field cut short:
// the runtime reads nothing else from a tool's input, and a whole file write
// need not cross the bridge.
const stepFields = ["command", "cmd", "file_path", "filePath", "filepath", "path", "target_file",
  "pattern", "query", "url", "description", "prompt"];
function stepInput(input) {
  if (typeof input === "string") return input.slice(0, 2000);
  if (!input || typeof input !== "object") return undefined;
  const picked = {};
  for (const field of stepFields) {
    const value = input[field];
    if (typeof value === "string") picked[field] = value.slice(0, 2000);
    else if (Array.isArray(value) && value.every(part => typeof part === "string")) {
      picked[field] = value.join(" ").slice(0, 2000);
    }
  }
  return picked;
}

// The most of what a tool asks that goes to the runtime (cate-model
// MAX_ASK_BYTES): what is longer is answered in the terminal.
const MAX_ASK_BYTES = 32 * 1024;
function fits(value, max = MAX_ASK_BYTES) {
  try {
    return Buffer.byteLength(JSON.stringify(value) ?? "") <= max;
  } catch {
    return false;
  }
}

// What an edit tool changes (cate-model edits.rs) crosses whole, for its lines
// are counted there; one that is too large goes without them.
const MAX_EDIT_BYTES = 512 * 1024;
const editFields = ["content", "patchText", "patch", "input", "edits", "old_string", "oldString",
  "oldText", "new_string", "newString", "newText"];
function editInput(name, input, max = MAX_EDIT_BYTES) {
  const picked = stepInput(input);
  if (!picked || !/edit|write|patch/i.test(name)) return picked;
  if (typeof input === "string") return fits(input, max) ? input : picked;
  const whole = { ...picked };
  for (const field of editFields) if (input[field] !== undefined) whole[field] = input[field];
  return fits(whole, max) ? whole : picked;
}

// A result's end, where the outcome is.
function stepOutput(text) {
  return typeof text === "string" && text ? text.slice(-4000) : undefined;
}
