#!/usr/bin/env python3
"""Stage the exact bounded PDF host verified with the native Servo fixture."""

import argparse
import json
from pathlib import Path
import runpy
import shutil

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE_RECEIPT = "fd8bd3108c76898435c2f1c454c2b2fff5ae7f941424b3ba2dbc9332c4db37c0"
HOST_EVIDENCE = "e10ca6c198ad754d7e36c7c2daf8d13ec7613e454fb76fddf9e5d14593708333"
OUTLINE_HOST_EVIDENCE = "325bbdd47e01a2e70aa9d524f103e7a7965029db3c3735ef439096589db6d8ef"
ATTACHMENT_HOST_EVIDENCE = "219b9727d0b1f123a459b5a745655b4ccf5102837740c6f69574a48cc79264d9"
LEFT = [29, 103, 187, 255]
RIGHT = [241, 169, 43, 255]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("native-pull-stage", "bounded-stage", "out", "frame-log"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--outline-fonts", action="store_true",
                        help="select the verified outline-font host and assets")
    parser.add_argument("--block-attachment-content", action="store_true",
                        help="select the verified outline host that blocks bounded attachment reads")
    args = parser.parse_args()
    if args.block_attachment_content and not args.outline_fonts:
        parser.error("--block-attachment-content requires --outline-fonts")
    helper = runpy.run_path(str(HERE / "stage-reviewed-release.py"))
    digest = helper["digest"]
    require = helper["require"]
    write_json = helper["write_json"]
    target = (ROOT / "target").resolve()
    base = args.native_pull_stage.resolve(strict=True)
    candidate = args.bounded_stage.resolve(strict=True)
    out = args.out.resolve()
    require(all(target in directory.parents for directory in (base, candidate, out)) and
            not out.exists(), "use verified private stages and a fresh output directory under target/")
    require(digest(base / "release.json") == BASE_RECEIPT, "unexpected native pull stage")
    host = candidate / "host-candidate"
    evidence = host / "evidence.json"
    if args.block_attachment_content:
        expected_evidence = ATTACHMENT_HOST_EVIDENCE
        bundle = "attachment-bundle.json"
        host_config = "bounded-pdf-attachment-host.json"
    elif args.outline_fonts:
        expected_evidence = OUTLINE_HOST_EVIDENCE
        bundle = "outline-bundle.json"
        host_config = "bounded-pdf-outline-host.json"
    else:
        expected_evidence = HOST_EVIDENCE
        bundle = "bounded-bundle.json"
        host_config = None
    require(digest(evidence) == expected_evidence, "unexpected bounded host evidence")
    observed = json.loads(evidence.read_bytes())
    pins = observed["sha256"]
    for file, pin in {
        host / "cate-browser-host": "host", host / "browser-host-notices.txt": "hostNotices",
        host / "audit.json": "audit", host / "Cargo.lock": "lock",
        candidate / "pdf/assets/manifest.json": "assetManifest",
        candidate / "bundle.json": "bundleDescriptor",
        ROOT / "assets/browser/pdf" / bundle: "bundleDescriptor",
    }.items():
        require(digest(file) == pins[pin], f"bounded host input differs: {file.name}")
    helper["check_audit"](host / "audit.json", host / "Cargo.lock", pins["lock"])
    receipt = json.loads((base / "release.json").read_bytes())
    require(digest(base / "source-evidence.json") == receipt["sourceEvidenceSha256"],
            "the native pull source inventory differs from its receipt")
    if host_config is not None:
        expected_host = json.loads((ROOT / "config" / host_config).read_bytes())
        require(expected_host == {
            "hostSha256": pins["host"], "assetManifestSha256": pins["assetManifest"],
            "sourceEvidenceSha256": receipt["sourceEvidenceSha256"],
            "workspaceCompatibility": observed["workspaceCompatibility"],
        }, f"the host evidence differs from {host_config}")
        receipt["compatibility"] = observed["workspaceCompatibility"]

    out.mkdir()
    try:
        for name in ("registry", "patched-sources", "notices"):
            shutil.copytree(base / name, out / name, symlinks=True)
        shutil.copyfile(base / "source-evidence.json", out / "source-evidence.json")
        for name in ("cate-browser-host", "browser-host-notices.txt", "audit.json", "Cargo.lock"):
            shutil.copy2(host / name, out / name)
        staged_host = out / "cate-browser-host"
        observations = helper["verify_frame"](staged_host, args.frame_log, True, True, True, True)
        require(digest(staged_host) == pins["host"], "the staged host changed during frame verification")
        frame = out / "frame-proof.json"
        write_json(frame, {"schema": 5, "hostSha256": pins["host"], "width": 64, "height": 64,
                           "left": LEFT, "right": RIGHT, "loopback": True, **observations})
        receipt.update(hostSha256=pins["host"], browserHostNoticesSha256=pins["hostNotices"],
                       auditSha256=pins["audit"], frameProofSha256=digest(frame),
                       boundedPdfManifestSha256=pins["assetManifest"])
        write_json(out / "release.json", receipt)
    except BaseException:
        shutil.rmtree(out)
        raise
    print(digest(out / "release.json"))


if __name__ == "__main__":
    main()
