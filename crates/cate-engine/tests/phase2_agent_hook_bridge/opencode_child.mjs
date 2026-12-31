import { existsSync } from "node:fs";
import { writeFile } from "node:fs/promises";

// As OpenCode does: the plugin its environment names.
// The plugin posts behind the events it is told of; a file written here must
// not reach the disk before Cate knows the turn.
const posts = [];
const fetched = globalThis.fetch;
globalThis.fetch = (url, options) => {
  const response = fetched(url, options);
  if (url.endsWith("/hook")) posts.push(response);
  return response;
};
const [source] = JSON.parse(process.env.OPENCODE_CONFIG_CONTENT).plugin;
const { CateHookBridge } = await import(source);
const plugin = await CateHookBridge({ directory: process.cwd() });
const parent = "ses_parent123";
const child = "ses_child123";
const send = async (type, properties) => {
  await plugin.event({ event: { type, properties } });
  // Its post starts a moment later, if it makes one.
  await new Promise((resolve) => setTimeout(resolve, 20));
  await posts.at(-1);
};
const tool = (sessionID, name, callID, state) =>
  send("message.part.updated", { part: { type: "tool", tool: name, sessionID, callID, state } });

await send("session.created", { info: { id: parent } });
await send("session.status", { sessionID: parent, status: { type: "busy" } });
await send("session.created", { info: { id: child, parentID: parent } });
await writeFile("parent.txt", "new");
await tool(parent, "edit", "parent-edit", {
  status: "completed", input: { filePath: "parent.txt" },
});
await writeFile("child.txt", "after");
await tool(child, "edit", "child-edit", {
  status: "completed", input: { filePath: "child.txt" },
});
await tool(child, "bash", "running", {
  status: "running", input: { command: "running fixture marker" },
});
await writeFile("failed.txt", "half\n");
await tool(child, "bash", "refused", {
  status: "error", input: { command: "refused fixture marker" }, error: "The user rejected permission to use this specific tool call.",
});
// Nothing else ends until the test has read what the failed call left.
await writeFile("opencode-call-failed", "");
while (!existsSync("opencode-go-on")) await new Promise((resolve) => setTimeout(resolve, 10));
for (const [name, path, text] of [
  ["write", "written.txt", "text\n"],
  ["apply_patch", "patched.txt", "after\n"],
  ["edit", "long.txt", "x".repeat(1024 * 1024)],
]) {
  await writeFile(path, text);
  await tool(parent, name, `parent-${name}`, { status: "completed", input: { filePath: path } });
}
await send("session.status", { sessionID: parent, status: { type: "idle" } });
await writeFile("opencode-plugin-finished", "");
