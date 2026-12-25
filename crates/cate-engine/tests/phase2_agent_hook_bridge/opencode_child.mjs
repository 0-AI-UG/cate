import { readFile, writeFile } from "node:fs/promises";

const source = await readFile(".opencode/plugin/cate-hook.js");
const { CateHookBridge } = await import(`data:text/javascript;base64,${source.toString("base64")}`);
const plugin = await CateHookBridge({ directory: process.cwd() });
const parent = "ses_parent123";
const child = "ses_child123";
const send = (type, properties) => plugin.event({ event: { type, properties } });
const tool = (sessionID, name, callID, state) =>
  send("message.part.updated", { part: { type: "tool", tool: name, sessionID, callID, state } });

await send("session.created", { info: { id: parent } });
await send("session.status", { sessionID: parent, status: { type: "busy" } });
await send("session.created", { info: { id: child, parentID: parent } });
await writeFile("parent.txt", "new");
await tool(parent, "edit", "parent-edit", {
  status: "completed", input: { filePath: "parent.txt", oldString: "old", newString: "new" },
});
await writeFile("child.txt", "after");
await tool(child, "edit", "child-edit", {
  status: "completed", input: { filePath: "child.txt", oldString: "before", newString: "after" },
});
await tool(child, "bash", "running", {
  status: "running", input: { command: "running fixture marker" },
});
await tool(child, "bash", "refused", {
  status: "error", input: { command: "refused fixture marker" }, error: "The user rejected permission to use this specific tool call.",
});
await writeFile("written.txt", "text\n");
await tool(parent, "write", "parent-write", {
  status: "completed", input: { filePath: "written.txt", content: "text\n" }, output: "Wrote file successfully.",
  metadata: { diagnostics: {}, filepath: `${process.cwd()}/written.txt`, exists: false },
});
await writeFile("patched.txt", "after\n");
await tool(parent, "apply_patch", "parent-patch", {
  status: "completed",
  input: { patchText: "*** Begin Patch\n*** Update File: patched.txt\n@@\n-before\n+after\n*** End Patch" },
  metadata: { diagnostics: {}, diff: "", files: [{
    filePath: `${process.cwd()}/patched.txt`, relativePath: "patched.txt", type: "update",
    patch: "", additions: 1, deletions: 1,
  }] },
});
await writeFile("long.txt", "x".repeat(1024 * 1024));
await tool(parent, "edit", "parent-long", {
  status: "completed", input: { filePath: "long.txt", oldString: "y", newString: "x".repeat(1024 * 1024) },
  metadata: { filediff: { file: `${process.cwd()}/long.txt`, patch: "", additions: 1, deletions: 1 } },
});
await send("session.status", { sessionID: parent, status: { type: "idle" } });
await plugin.dispose();
await writeFile("opencode-plugin-finished", "");
