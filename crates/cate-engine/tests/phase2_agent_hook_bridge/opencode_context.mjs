import { readFile, rename, writeFile } from "node:fs/promises";

const source = await readFile(".opencode/plugin/cate-hook.js");
const { CateHookBridge } = await import(`data:text/javascript;base64,${source.toString("base64")}`);
const plugin = await CateHookBridge({ directory: process.cwd() });
const sessionID = "ses_context123";
const send = (type, properties) => plugin.event({ event: { type, properties } });

await send("session.created", { info: { id: sessionID } });
const contexts = [];
for (const text of ["First question", "Second question"]) {
  await plugin["chat.message"](
    { sessionID },
    { message: { role: "user", sessionID }, parts: [{ type: "text", text }] },
  );
  await send("session.status", { sessionID, status: { type: "busy" } });
  const system = [];
  await plugin["experimental.chat.system.transform"]({ sessionID }, { system });
  contexts.push(system[0] ?? null);
  await send("session.status", { sessionID, status: { type: "idle" } });
}
await plugin.dispose();
await writeFile("prompt-contexts", JSON.stringify(contexts));
await writeFile("prompts-finished.part", "");
await rename("prompts-finished.part", "prompts-finished");
