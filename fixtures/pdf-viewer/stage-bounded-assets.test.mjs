import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { cp, mkdtemp, readFile, readdir, rm, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { stageBoundedAssets } from "./stage-bounded-assets.mjs";

const target = fileURLToPath(new URL("../../target/", import.meta.url));
const baseline = join(target, "pdf-preview-398/pdf");
const manifest = "assets/manifest.json";
const payload = "assets/browser/pdf/";
const scratch = await mkdtemp(join(target, "pdf-bounded-assets-test-"));
after(() => rm(scratch, { recursive: true, force: true }));
const hash = bytes => createHash("sha256").update(bytes).digest("hex");

test("the isolated candidate is reproducible and seals all assets and notices", async () => {
  const before = await readFile(join(baseline, manifest));
  const first = join(scratch, "first");
  const second = join(scratch, "second");
  const descriptor = await stageBoundedAssets(baseline, first);
  assert.deepEqual(await stageBoundedAssets(baseline, second), descriptor);
  assert.deepEqual(await readdir(first).then(files => files.sort()), ["bundle.json", "pdf"]);
  assert.deepEqual(await readdir(join(first, "pdf")), ["assets"]);
  assert.deepEqual(JSON.parse(await readFile(join(first, "bundle.json"))), descriptor);
  const manifestBytes = await readFile(join(first, "pdf", manifest));
  assert.deepEqual(await readFile(join(second, "pdf", manifest)), manifestBytes);
  assert.equal(hash(manifestBytes), descriptor.overlay_sha256);

  const assets = JSON.parse(manifestBytes).assets;
  const upstream = new Map(JSON.parse(before).assets.map(asset => [asset.path, asset]));
  const modified = [];
  const added = [];
  const root = join(first, "pdf");
  for (const asset of assets) {
    assert.equal(hash(await readFile(join(root, asset.path))), asset.sha256, asset.path);
    assert.equal(hash(await readFile(join(root, asset.license_file))), asset.license_sha256, asset.license_file);
    const original = upstream.get(asset.path);
    if (original && original.sha256 !== asset.sha256) {
      modified.push(asset.path.slice(payload.length));
      assert.deepEqual({ ...asset, sha256: original.sha256 }, original);
    } else if (!original) {
      added.push(asset.path.slice(payload.length));
      assert.equal(asset.license, "MIT");
    }
  }
  assert.equal(assets.length, 407);
  assert.deepEqual(modified, ["build/pdf.mjs", "build/pdf.worker.mjs", "web/viewer.mjs"]);
  assert.deepEqual(added, ["web/range-bootstrap.mjs", "web/viewer-range-overlay.mjs"]);
  assert.deepEqual(await readFile(join(baseline, manifest)), before);

  const viewerHelper = await import(pathToFileURL(join(root, payload, "web/viewer-range-overlay.mjs")));
  assert.equal(typeof viewerHelper.beginViewerRange, "function");
  assert.equal(viewerHelper.applyViewerRangeOverlay, undefined);
  const worker = await import(pathToFileURL(join(root, payload, "build/pdf.worker.mjs")));
  assert.deepEqual(Object.keys(worker), ["WorkerMessageHandler"]);
  await assert.rejects(stageBoundedAssets(baseline, first), { code: "EEXIST" });
  assert.deepEqual(await readFile(join(first, "pdf", manifest)), manifestBytes);
});

test("changed baseline bytes, symlinks and extra files fail before output is published", async () => {
  const input = join(scratch, "altered-input");
  const output = join(scratch, "refused");
  await cp(baseline, input, { recursive: true });
  const path = join(input, payload, "build/pdf.mjs");
  await writeFile(path, "tampered staged module");
  await assert.rejects(stageBoundedAssets(input, output), /Pinned PDF stage member digest differs/);
  assert.ok(!(await readdir(scratch)).includes("refused"));
  await rm(path);
  await symlink(join(baseline, payload, "build/pdf.mjs"), path);
  await assert.rejects(stageBoundedAssets(input, output), /Unexpected PDF stage member/);
  await rm(path);
  await cp(join(baseline, payload, "build/pdf.mjs"), path);
  await writeFile(join(input, "assets/unexpected.mjs"), "extra asset");
  await assert.rejects(stageBoundedAssets(input, output), /Unexpected PDF stage member/);
  assert.ok(!(await readdir(scratch)).includes("refused"));
});
