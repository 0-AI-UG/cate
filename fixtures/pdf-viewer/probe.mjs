import { getDocument, GlobalWorkerOptions } from "./build/pdf.mjs";

const result = document.querySelector("#result");

async function bytes(path) {
  const response = await fetch(path);
  if (!response.ok) {
    throw new Error(`${path}: ${response.status}`);
  }
  return response.arrayBuffer();
}

async function renderPage(filename, inspectPage) {
  const worker = new Worker("./build/pdf.worker.mjs", { type: "module" });
  GlobalWorkerOptions.workerPort = worker;
  const local = (path) => new URL(path, import.meta.url).href;
  const loading = getDocument({
    url: local(filename),
    cMapUrl: local("./web/cmaps/"),
    standardFontDataUrl: local("./web/standard_fonts/"),
    wasmUrl: local("./web/wasm/"),
    iccUrl: local("./web/iccs/"),
    useSystemFonts: false,
  });
  try {
    const document = await loading.promise;
    const page = await document.getPage(1);
    const text = await page.getTextContent();
    const canvas = globalThis.document.querySelector("canvas");
    const viewport = page.getViewport({ scale: 1 });
    canvas.width = viewport.width;
    canvas.height = viewport.height;
    await page.render({ canvas, viewport }).promise;
    const image = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height);
    inspectPage(text, image);
  } finally {
    await loading.destroy();
    worker.terminate();
  }
}

async function verify() {
  await renderPage("./fixture.pdf", (text, image) => {
    if (text.items.map((item) => item.str).join("") !== "Local PDF.js") {
      throw new Error("extracted page text differs from the fixture");
    }
    if (!image.data.some((value, index) => index % 4 === 0 && value < 32)) {
      throw new Error("render produced no visible text pixels");
    }
  });

  await renderPage("./scan.pdf", (text, image) => {
    if (text.items.length !== 0 || image.width !== 48 || image.height !== 48) {
      throw new Error("scan fixture did not render as a 48×48 image-only page");
    }
    for (const [x, y, rgb] of [
      [12, 12, [240, 32, 64]],
      [36, 12, [16, 208, 96]],
      [12, 36, [40, 80, 224]],
      [36, 36, [248, 216, 32]],
    ]) {
      const offset = 4 * (y * image.width + x);
      if (image.data[offset + 3] !== 255 ||
          rgb.some((value, channel) => Math.abs(image.data[offset + channel] - value) > 3)) {
        throw new Error(`scan pixel (${x}, ${y}) differs from the embedded image`);
      }
    }
  });

  await bytes("./web/cmaps/78-EUC-H.bcmap");
  await bytes("./web/iccs/CGATS001Compat-v2-micro.icc");
  for (const codec of ["jbig2.wasm", "openjpeg.wasm", "qcms_bg.wasm"]) {
    await WebAssembly.compile(await bytes(`./web/wasm/${codec}`));
  }
  await import("./web/wasm/jbig2_nowasm_fallback.js");
  await import("./web/wasm/openjpeg_nowasm_fallback.js");
}

try {
  await verify();
  result.textContent = "PASS";
} catch (error) {
  result.textContent = `FAIL ${error.message}`;
}
await fetch("/result", { method: "POST", body: result.textContent });
