// How Cate's code in an agent CLI tells Cate something, in the plain JavaScript
// that OpenCode's plugin, Pi's extension and Codex's bridge share. Claude's
// module does the same with its engine's own calls (claudeModule.ts).

export const DELIVERY_JS = `/** Tells Cate, and again for a minute when it was too busy to answer: a lost
 *  post would leave the agent's state wrong. */
async function deliver(url, headers, body) {
  // Cate may have taken one it was too slow to answer: the id says it is the same.
  const id = Date.now() + "-" + Math.random()
  for (const since = Date.now(); ;) {
    try { await (await fetch(url, { method: "POST", headers: { ...headers, "x-cate-post": id }, signal: AbortSignal.timeout(3000), body })).arrayBuffer(); return }
    catch (error) { if (/refused/i.test(String(error?.cause?.code ?? error?.code ?? "")) || Date.now() - since > 60000) return }
    await new Promise((resolve) => setTimeout(resolve, 500))
  }
}
/** Until Cate heard it; the agent goes on when that takes long. */
const briefly = (delivery) => new Promise((resolve) => {
  const timer = setTimeout(resolve, 3000)
  void delivery.then(() => { clearTimeout(timer); resolve() })
})`
