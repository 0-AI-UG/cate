import { readFile, rename, writeFile } from "node:fs/promises";

const source = await readFile(".pi/extensions/cate-hook.ts");
const { default: extension } = await import(`data:text/javascript;base64,${source.toString("base64")}`);
const handlers = new Map();
extension({ on: (kind, handler) => handlers.set(kind, handler) });
const ctx = {
  cwd: process.cwd(),
  isIdle: () => true,
  sessionManager: { getSessionId: () => "pi-context-session", getLeafId: () => undefined },
};
const send = (type, fields) => handlers.get(type)({ type, ...fields }, ctx);

await send("session_start", { reason: "startup" });
const contexts = [];
for (const prompt of ["First question", "Second question"]) {
  const reply = await send("before_agent_start", { messageType: "user", prompt });
  contexts.push(reply?.message.content ?? null);
  await send("agent_settled");
}
await writeFile("prompt-contexts", JSON.stringify(contexts));
await writeFile("prompts-finished.part", "");
await rename("prompts-finished.part", "prompts-finished");
