import { createHash } from "node:crypto";
import { constants } from "node:fs";
import { lstat, mkdir, mkdtemp, open, readFile, readdir, realpath, rename, rm, writeFile } from "node:fs/promises";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { overlayBoundedClient } from "./client-bounded-overlay.mjs";
import { applyViewerRangeOverlay } from "./viewer-range-overlay.mjs";
import { overlayWorkerManager } from "./worker-manager-overlay.mjs";

const repository = fileURLToPath(new URL("../../", import.meta.url));
const fixture = fileURLToPath(new URL("./", import.meta.url));
const manifestPath = "assets/manifest.json";
const pdfPath = "assets/browser/pdf/";
const maxManifest = 512 * 1024;
const maxAsset = 8 * 1024 * 1024;
const defaultDescriptorSha256 = "a5b3ad17c76a31e72faf9fc14b1d131be37bdd092c3643e85cb208fb22e79476";
const projectNoticeSha256 = "1e585acefe712004c775251ae0146fc72ac59fc776851b0bc227130f429d585c";
const fixtureSource = "https://github.com/0-AI-UG/cate/blob/rewrite/rust/fixtures/pdf-viewer/";

function require(condition, message) {
  if (!condition) throw new Error(message);
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

function jsonBytes(value) {
  return `${JSON.stringify(value, null, 2)}\n`;
}

function assetTreeSha256(members) {
  const keys = [...members.keys()].sort();
  // Use the same key order and separators as the PDF stage's json.dumps call.
  return sha256(`{${keys.map(path => `${JSON.stringify(path)}: ${JSON.stringify(members.get(path))}`).join(", ")}}`);
}

function expectedMembers(manifest) {
  const assets = new Set();
  const members = new Map();
  function add(path, digest) {
    require(/^[A-Za-z0-9_.+\/-]+$/u.test(path) && path.split("/").every(part => part && part !== "." && part !== ".."),
      `Invalid PDF stage member: ${path}`);
    require(/^[0-9a-f]{64}$/u.test(digest) && (!members.has(path) || members.get(path) === digest),
      `Conflicting PDF stage member digest: ${path}`);
    members.set(path, digest);
  }
  for (const asset of manifest.assets) {
    require(asset.path.startsWith(pdfPath) && !assets.has(asset.path), `Invalid PDF asset: ${asset.path}`);
    require(asset.source.startsWith("https://") && asset.license.trim(), `Missing asset provenance: ${asset.path}`);
    assets.add(asset.path);
    add(asset.path, asset.sha256);
    add(asset.license_file, asset.license_sha256);
  }
  return members;
}

async function readRegular(path, limit) {
  const file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const metadata = await file.stat();
    require(metadata.isFile() && metadata.size <= limit, `Invalid PDF stage file: ${path}`);
    const bytes = Buffer.alloc(metadata.size + 1);
    let offset = 0;
    while (offset < bytes.length) {
      const { bytesRead } = await file.read(bytes, offset, bytes.length - offset, offset);
      if (bytesRead === 0) break;
      offset += bytesRead;
    }
    require(offset === metadata.size, `PDF stage file changed while reading: ${path}`);
    return bytes.subarray(0, offset);
  } finally {
    await file.close();
  }
}

async function verifyStage(stage, descriptor) {
  require((await lstat(stage)).isDirectory() && (await lstat(join(stage, "assets"))).isDirectory(),
    "PDF stage must have ordinary, unaliased directories");
  const manifestBytes = await readRegular(join(stage, manifestPath), maxManifest);
  require(sha256(manifestBytes) === descriptor.overlay_sha256, "PDF stage manifest differs from its descriptor");
  const manifest = JSON.parse(manifestBytes);
  require(manifest.schema === 2 && manifest.pending.length === 0 && manifest.assets.length === descriptor.asset_count,
    "PDF stage manifest is incomplete or has the wrong asset count");
  const members = expectedMembers(manifest);
  require(assetTreeSha256(members) === descriptor.asset_tree_sha256, "PDF asset tree differs from its descriptor");
  const pending = new Set([manifestPath, ...members.keys()]);
  const allowedDirectories = new Set();
  for (const member of pending) {
    for (let parent = dirname(member); parent !== "."; parent = dirname(parent)) allowedDirectories.add(parent);
  }
  async function walk(path = "") {
    for (const entry of await readdir(join(stage, path), { withFileTypes: true })) {
      const name = path ? `${path}/${entry.name}` : entry.name;
      if (entry.isDirectory() && allowedDirectories.has(name)) {
        await walk(name);
      } else {
        require(entry.isFile() && pending.delete(name), `Unexpected PDF stage member: ${name}`);
      }
    }
  }
  await walk();
  require(pending.size === 0, `Missing PDF stage members: ${[...pending].join(", ")}`);
  return { manifest, members };
}

async function writeMember(stage, path, bytes) {
  const destination = join(stage, path);
  await mkdir(dirname(destination), { recursive: true });
  await writeFile(destination, bytes, { flag: "wx" });
}

function browserViewerHelper(source) {
  const boundary = "\n// The native candidate stages this module and range-bootstrap.mjs";
  const buildMethod = "export async function applyViewerRangeOverlay(";
  require(source.indexOf(boundary) >= 0 && source.indexOf(boundary) === source.lastIndexOf(boundary) &&
    source.indexOf(buildMethod) > source.indexOf(boundary), "Viewer overlay's browser/build boundary differs");
  const module = source.slice(0, source.indexOf(boundary));
  const buildPin = /^const viewerSha256 = "[0-9a-f]{64}";\n/mu;
  require(buildPin.test(module) && !module.includes("node:"), "Unexpected browser viewer helper");
  return module.replace(buildPin, "");
}

function browserWorker(source, { blockAttachmentContent }) {
  const fixtureExports = `export {
  WorkerMessageHandler, Stream, ChunkedStream, MissingDataException, BoundedChunkLimitError,
};`;
  const worker = overlayWorkerManager(source, { blockAttachmentContent });
  require(worker.indexOf(fixtureExports) >= 0 && worker.indexOf(fixtureExports) === worker.lastIndexOf(fixtureExports),
    "Bounded worker's fixture exports differ");
  return worker.replace(fixtureExports, "export { WorkerMessageHandler };");
}

export async function stageBoundedAssets(base, output, {
  outlineFonts = false,
  blockAttachmentContent = false,
} = {}) {
  require(!blockAttachmentContent || outlineFonts, "Blocking PDF attachment content requires the outline variant");
  const target = await realpath(join(repository, "target"));
  const destination = resolve(output);
  const parent = await realpath(dirname(destination));
  require(parent === target || relative(target, parent).split("/")[0] !== "..",
    "Bounded candidate output must be under target/");
  const defaultDescriptor = await readFile(join(repository, "assets/browser/pdf/bundle.json"));
  require(sha256(defaultDescriptor) === defaultDescriptorSha256, "The default PDF bundle descriptor differs from its pin");
  const descriptor = JSON.parse(defaultDescriptor);
  const { manifest, members } = await verifyStage(base, descriptor);
  const notice = await readFile(join(repository, "LICENSE"));
  require(sha256(notice) === projectNoticeSha256, "The Cate MIT notice differs from its pin");
  const licenseFile = `assets/licenses/pdfjs-${descriptor.version}/cate-bounded-preview-MIT.txt`;
  const transforms = new Map([
    [`${pdfPath}build/pdf.mjs`, overlayBoundedClient],
    [`${pdfPath}build/pdf.worker.mjs`, source => browserWorker(source, { blockAttachmentContent })],
    [`${pdfPath}web/viewer.mjs`, source => applyViewerRangeOverlay(source, { outlineFonts, blockAttachmentContent })],
  ]);
  const scratch = await mkdtemp(join(parent, ".bounded-pdf-stage-"));
  const stage = join(scratch, "pdf");
  try {
    for (const [path, digest] of members) {
      let bytes = await readRegular(join(base, path), maxAsset);
      require(sha256(bytes) === digest, `Pinned PDF stage member digest differs: ${path}`);
      const transform = transforms.get(path);
      if (transform) {
        const code = await transform(bytes.toString("utf8"));
        bytes = Buffer.from(`// Modified by Cate for the private bounded PDF preview fixture.\n${code}`);
        manifest.assets.find(asset => asset.path === path).sha256 = sha256(bytes);
      }
      await writeMember(stage, path, bytes);
    }
    await writeMember(stage, licenseFile, notice);
    for (const name of ["range-bootstrap.mjs", "viewer-range-overlay.mjs"]) {
      const input = await readFile(join(fixture, name), "utf8");
      const code = name === "viewer-range-overlay.mjs" ? browserViewerHelper(input) : input;
      const path = `${pdfPath}web/${name}`;
      await writeMember(stage, path, code);
      manifest.assets.push({ path, sha256: sha256(code), source: fixtureSource + name,
        license: "MIT", license_file: licenseFile, license_sha256: projectNoticeSha256 });
    }
    manifest.assets.sort((left, right) => {
      if (left.path === right.path) return 0;
      return left.path < right.path ? -1 : 1;
    });
    const manifestBytes = jsonBytes(manifest);
    const candidate = { ...descriptor, asset_count: manifest.assets.length,
      asset_tree_sha256: assetTreeSha256(expectedMembers(manifest)), overlay_sha256: sha256(manifestBytes) };
    await writeMember(stage, manifestPath, manifestBytes);
    await verifyStage(stage, candidate);
    await writeFile(join(scratch, "bundle.json"), jsonBytes(candidate), { flag: "wx" });

    await mkdir(destination);
    try {
      await rename(stage, join(destination, "pdf"));
      await rename(join(scratch, "bundle.json"), join(destination, "bundle.json"));
    } catch (error) {
      await rm(destination, { recursive: true, force: true });
      throw error;
    }
    return candidate;
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { values } = parseArgs({ options: { base: { type: "string" }, out: { type: "string" },
    "outline-fonts": { type: "boolean" }, "block-attachment-content": { type: "boolean" } } });
  require(values.base && values.out,
    "Usage: node stage-bounded-assets.mjs --base <pinned stage> --out <new target directory> " +
    "[--outline-fonts [--block-attachment-content]]");
  const descriptor = await stageBoundedAssets(resolve(values.base), values.out, {
    outlineFonts: values["outline-fonts"],
    blockAttachmentContent: values["block-attachment-content"],
  });
  process.stdout.write(jsonBytes({ asset_count: descriptor.asset_count, asset_tree_sha256: descriptor.asset_tree_sha256,
    overlay_sha256: descriptor.overlay_sha256 }));
}
