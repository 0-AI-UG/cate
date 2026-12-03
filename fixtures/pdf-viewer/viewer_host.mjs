import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";

const [port, url] = process.argv.slice(2);
const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
const page = targets.find((target) => target.type === "page" && target.url === "about:blank");
assert.ok(page, "the private browser has a blank viewer tab");
const socket = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve, { once: true });
  socket.addEventListener("error", reject, { once: true });
});
let id = 0;
const pending = new Map();
socket.addEventListener("message", ({ data }) => {
  const packet = JSON.parse(data);
  pending.get(packet.id)?.(packet);
  pending.delete(packet.id);
});
async function call(method, params) {
  const next = ++id;
  const packet = await new Promise((resolve) => {
    pending.set(next, resolve);
    socket.send(JSON.stringify({ id: next, method, params }));
  });
  assert.ok(!packet.error, JSON.stringify(packet.error));
  return packet.result;
}
async function evaluate(expression) {
  return call("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
}

try {
  const navigation = await call("Page.navigate", { url });
  assert.ok(!navigation.errorText, navigation.errorText);
  const sample = `(() => {
    const app = globalThis.PDFViewerApplication;
    const canvas = document.querySelector('.page canvas');
    if (!canvas?.width || !app?.pdfDocument) return null;
    const context = canvas.getContext('2d');
    if (!context) return null;
    const colors = [[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]]
      .map(([x, y]) => [...context.getImageData(canvas.width * x, canvas.height * y, 1, 1).data]);
    return {
      controls: Boolean(document.getElementById('toolbarViewer')),
      pages: app.pdfDocument.numPages,
      scripting: globalThis.PDFViewerApplicationOptions.get('enableScripting'),
      dedicated_worker: app.pdfLoadingTask?._worker?.port instanceof Worker,
      colors,
    };
  })()`;
  const expected = [[240, 32, 64, 255], [16, 208, 96, 255], [40, 80, 224, 255], [248, 216, 32, 255]];
  const matches = (result) => result?.colors.every((color, row) =>
    color.every((channel, index) => Math.abs(channel - expected[row][index]) <= 3));
  const deadline = Date.now() + 12000;
  let viewer;
  do {
    const observation = await evaluate(sample);
    assert.ok(!observation.exceptionDetails, JSON.stringify(observation.exceptionDetails));
    viewer = observation.result.value;
    if (matches(viewer)) break;
    await sleep(100);
  } while (Date.now() < deadline);
  assert.ok(matches(viewer), `viewer did not paint the admitted PDF: ${JSON.stringify(viewer)}`);
  assert.ok(viewer.controls);
  assert.equal(viewer.pages, 1);
  assert.equal(viewer.scripting, false);
  assert.ok(viewer.dedicated_worker,
    "PDF.js started a dedicated worker for the served module");
  const result = await evaluate(`(async () => {
    const range = await fetch('/document.pdf', { headers: { Range: 'bytes=0-7' } });
    return { status: range.status, span: range.headers.get('Content-Range'), bytes: await range.text() };
  })()`);
  assert.ok(!result.exceptionDetails, JSON.stringify(result.exceptionDetails));
  const range = result.result.value;
  assert.equal(range.status, 206);
  assert.match(range.span, /^bytes 0-7\/\d+$/);
  assert.equal(range.bytes, "%PDF-1.4");
  process.stdout.write(JSON.stringify({ viewer, range }));
} finally {
  socket.close();
}
