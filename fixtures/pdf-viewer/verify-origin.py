#!/usr/bin/env python3
"""Replay PDF.js worker URL selection and verify the pinned Servo fetch path."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile
import zipfile


ROOT = Path(__file__).resolve().parents[2]
BUNDLE = ROOT / "assets/browser/pdf/bundle.json"
SERVO_REVISION = "4e136d8ef31b7c4748fbfac606ca463f3efd7537"
SERVO_PACKAGES = {
    "servo-url": ("components/url", "32ded84830b695220e51ca050dfa7d142ccf6856131208a8bf3cbb3edf20b045"),
    "servo-net": ("components/net", "e274e25650db0dacd2a290d13f51effd12735c17d5448403c2c77fea530e034d"),
    "servo-script": ("components/script", "b6c3e52be4165b3f98b992f384156b049d30b769004a96cf52903ea27cd32f9b"),
}


def check(condition, message):
    if not condition:
        raise ValueError(message)


def pinned_bytes(path, digest):
    data = path.read_bytes()
    check(hashlib.sha256(data).hexdigest() == digest, f"source digest mismatch: {path.name}")
    return data


def source_lines(text, markers):
    results = {}
    for name, marker in markers.items():
        matches = list(re.finditer(re.escape(marker), text))
        check(len(matches) == 1, f"expected one source line for {name}")
        results[name] = text.count("\n", 0, matches[0].start()) + 1
    check(list(results.values()) == sorted(results.values()), "source execution order changed")
    return results


def servo_member(stage, package, member, markers):
    prefix = f"{package}-0.8.0"
    upstream, digest = SERVO_PACKAGES[package]
    data = pinned_bytes(stage / "registry" / f"{prefix}.crate", digest)
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        vcs = json.load(archive.extractfile(f"{prefix}/.cargo_vcs_info.json"))
        check(vcs["git"]["sha1"] == SERVO_REVISION and vcs["path_in_vcs"] == upstream,
              f"unexpected Servo source identity for {prefix}")
        source = archive.extractfile(f"{prefix}/{member}").read()
    staged = stage / "patched-sources" / prefix / member
    if staged.exists():
        check(staged.read_bytes() == source, f"staged source differs: {prefix}/{member}")
    return {"path": f"{upstream}/{member}", "archive_sha256": digest,
            "lines": source_lines(source.decode(), markers)}


def replay_worker(archive):
    distribution = json.loads(BUNDLE.read_text())["distribution"]
    with zipfile.ZipFile(io.BytesIO(pinned_bytes(archive, distribution["sha256"]))) as source:
        code = source.read("build/pdf.mjs").decode()
    matches = re.findall(r"^function (?:isSameOrigin|getWorkerSrc)\(.*?^}", code, re.MULTILINE | re.DOTALL)
    check(len(matches) == 2, "could not locate the exact pinned PDF.js worker functions")
    script = """
import assert from 'node:assert/strict';
import { resolveObjectURL } from 'node:buffer';
const workerPath = '/build/pdf.worker.mjs';
const authority = '0123456789abcdef0123456789abcdef';
const cases = [
  ['cate-pdf', `cate-pdf://${authority}`, 'null', false],
  ['https', `https://${authority}.invalid`, `https://${authority}.invalid`, true],
];
const results = {};
for (const [name, url, origin, direct] of cases) {
  globalThis.window = { location: new URL(url + '/web/viewer.html') };
  assert.equal(window.location.origin, origin);
  assert.equal(isSameOrigin(window.location, workerPath), direct);
  const source = getWorkerSrc(workerPath);
  let wrapper = null;
  if (direct) {
    assert.equal(source, workerPath);
  } else {
    assert.ok(source.startsWith('blob:'));
    wrapper = await resolveObjectURL(source).text();
    assert.equal(wrapper, `await import("${url}${workerPath}");`);
    URL.revokeObjectURL(source);
  }
  results[name] = { origin, direct, wrapper };
}
console.log(JSON.stringify(results));
"""
    result = subprocess.run(["node", "--input-type=module"], text=True,
                            input="\n".join(matches) + script, capture_output=True, timeout=10)
    check(result.returncode == 0, f"PDF.js worker replay failed: {result.stderr.strip()}")
    return {"distribution_sha256": distribution["sha256"], "cases": json.loads(result.stdout)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="official pinned PDF.js distribution ZIP")
    parser.add_argument("--stage", type=Path, default=ROOT / "target/servo-dev-stage",
                        help="reviewed Servo stage with original archives and patched sources")
    args = parser.parse_args()
    stage = args.stage
    report = {
        "scope": "PDF.js worker URL replay in Node and static Servo source checks",
        "servo_revision": SERVO_REVISION,
        "servo_origin": servo_member(stage, "servo-url", "origin.rs", {
            "derive_origin": "match url.origin()",
            "opaque_mapping": "Origin::Opaque(_) => ImmutableOrigin::new_opaque()",
            "fresh_opaque_id": "pub fn new_opaque() -> ImmutableOrigin {\n"
                               "        ImmutableOrigin::Opaque(OpaqueOrigin {\n"
                               "            id: Uuid::new_v4()",
        }),
        "servo_worker_module": servo_member(stage, "servo-script", "scripting/script_module.rs", {
            "top_level_worker_requires_same_origin": "Destination::Worker | Destination::SharedWorker if is_top_level => RequestMode::SameOrigin",
        }),
        "servo_fetch": servo_member(stage, "servo-net", "fetch/methods.rs", {
            "csp_failure": "response = Some(Response::network_error(NetworkError::ContentSecurityPolicy))",
            "embedding_intercept": ".intercept_request(request, &mut response, &fetch_params.timing_info)",
            "response_override": "let mut response = match response {",
            "compare_request_origin": "*origin == request.current_url_with_blob_claim().origin()",
            "fetchable_protocol_exception": "context.protocols.is_fetchable(current_scheme)",
            "reject_cross_origin": "else if request.mode == RequestMode::SameOrigin",
        }),
        "servo_interceptor": servo_member(stage, "servo-net", "request_interceptor.rs", {
            "form_public_request": "let web_resource_request = WebResourceRequest {",
            "include_referrer": "referrer_url: request.referrer.to_url().cloned()",
            "route_by_view": "request.target_webview_id,",
            "replace_response": "*response = Some(response_override)",
        }),
        "pdfjs_worker": replay_worker(args.archive),
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
