#!/usr/bin/env python3
"""Verify published source archives and notices in the retained Servo audit."""

import argparse
from collections import defaultdict
from hashlib import sha256
import io
import json
from pathlib import Path, PurePosixPath
import re
import sys
import tarfile
import tomllib


ROOT = Path(__file__).resolve().parents[2]
REPORTS = ROOT / "reports/servo-embedding-probe"
PREFIX = "compatibility-itertools"
SUMMARY_SHA256 = "b13a8462e8ff9a7dd07dadfa6bfd3bef50cfb2c76dc8a3aa6d0b302da7d7d4e5"
PATCHED_AUDITS = {
    "compatibility-synstructure": (
        "audit-synstructure", "35fea02181bc9ca80efe765597e7fc57fb63654a042da8c883e62a953f0dacc6",
    ),
    "compatibility-syn-final": (
        "audit-syn-final", "6cc757d8aa171e1d07bffcbca309ac6aae4a39d37d6eadf90ad0949df3ae753d",
    ),
}
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
DIRECT = ("servo", "0.8.0")
REVISION = "4e136d8ef31b7c4748fbfac606ca463f3efd7537"
NOTICE_SHA256 = "1af2d2b02d9c86030d29ed77117ca7a1b0e4b6ff35bcf8eeb124867d0f5cb59e"
NOTICE_URL = f"https://raw.githubusercontent.com/servo/servo/{REVISION}/LICENSE"
EMBEDDED_MPL_PROVENANCE_SHA256 = "f4105669a43cac015a08c149b359fbb58cd1c6dd0873f8bd5b57f5d8b2461c3b"
VENDORED_NOTICE_PROVENANCE_SHA256 = "adecd6eae7a78d8c5de4321507fb2784562b93dfd79763587f12d7aa9f41360d"
MPL_TEXT_SHA256 = "3f3d9e0024b1921b067d6f7f88deb4a60cbe7a78e76c64e3f1d7fc3b779b9d04"
MPL_TEXT_URL = "https://www.mozilla.org/MPL/2.0/index.txt"
MOZJS_REVISION = "6e69c1624194d7d678fb8f85830e9fd242c765a2"
MOZILLA_CHANGESET = "d63de7b9609253a860fbb0050f678700f4cdc492"
MOZJS_POINTER_SHA256 = "a799adf18bfb1911f16086dc0e2a6d1cd0e31272f47e7ee6841b465b74d249de"
MOZJS_NOTICE_SHA256 = "c236062699b8ef1a19aa5149da0d3a33ed26fd05fb10e40afb4d692571edd64e"
MOZILLA_SOURCE = f"https://hg-edge.mozilla.org/releases/mozilla-esr153/raw-file/{MOZILLA_CHANGESET}"
WEBDRIVER_PROVENANCE_SHA256 = "467139e348a80ca025ee4232ab79b767b1250f80305a7c62b0bf7ea2abb80b4d"
WEBDRIVER_NOTICE_WITNESS = "src/common.rs"
WEBRENDER_REVISION = "2e341fa14234aa6f1dfb8d3309e7eae0f5d1d7f7"
WEBRENDER_PATCHED_REVISION = "d399b904fdce7bab553fb6514204790155a7fb07"
WEBRENDER_NOTICE = "b946744aeda89b467929585fe8eeb5461847695220c1b168fb375d8abd4ea3d0"
UPSTREAM_NOTICES = {
    ("https://github.com/dropbox/rust-alloc-no-stdlib",
     "0a81fd6928ea3b33c8cd484aa4575d50ffb98012", "BSD-3-Clause", "alloc-stdlib"):
        "c0c56f26d9c051cac4d200c34c84e7ae9aaa853e01a982a1df08b09931e518ae",
    **{
        ("https://github.com/servo/webrender", WEBRENDER_REVISION, "MPL-2.0", path):
            WEBRENDER_NOTICE
        for path in ("webrender_api", "webrender_build")
    },
    **{
        ("https://github.com/servo/webrender", WEBRENDER_PATCHED_REVISION, "MPL-2.0", path):
            WEBRENDER_NOTICE
        for path in ("webrender", "wr_glyph_rasterizer")
    },
}
NOTICE_NAME = re.compile(
    r"(?:license|licence|copying|notice|copyright)"
    r"(?:[-_][a-z0-9][a-z0-9_-]*(?:\.[0-9]+)*|\.(?:lesser|gpl|bsd(?:-3(?:-clause)?)?|mit))?"
    r"(?:\.(?:txt|md|rst))?",
    re.IGNORECASE,
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return sha256(data).hexdigest()


def pinned(path, expected):
    require(path.is_file() and not path.is_symlink(), f"missing regular input: {path}")
    data = path.read_bytes()
    require(digest(data) == expected, f"SHA-256 mismatch: {path}")
    return data


def archive_files(data, root, ignored=frozenset()):
    files = {}
    seen = set()
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for entry in archive:
            path = PurePosixPath(entry.name)
            require(path not in seen, f"repeated archive path: {entry.name}")
            seen.add(path)
            if entry.name in ignored:
                require(entry.isfile(), f"invalid metadata entry: {entry.name}")
                continue
            require(
                path.parts and path.parts[0] == root
                and not any(part == ".." or "\\" in part for part in path.parts)
                and path.as_posix() == entry.name.rstrip("/"),
                f"unexpected archive path: {entry.name}",
            )
            if entry.isdir():
                continue
            require(entry.isfile() and len(path.parts) > 1, f"invalid archive entry: {entry.name}")
            files[PurePosixPath(*path.parts[1:]).as_posix()] = archive.extractfile(entry).read()
    return files


def candidate_rejections(lock, report_dir, prefix=PREFIX):
    policy = json.loads(pinned(report_dir / f"{PREFIX}-summary.json", SUMMARY_SHA256))
    if prefix == PREFIX:
        archive_root, summary = "audit-after", policy
    else:
        archive_root, summary_sha256 = PATCHED_AUDITS[prefix]
        summary = json.loads(pinned(report_dir / f"{prefix}-summary.json", summary_sha256))
    tools = json.loads((ROOT / "config/tools.json").read_bytes())
    release = json.loads((ROOT / "config/release.json").read_bytes())
    targets = {target for key in ("desktop_targets", "engine_targets", "mobile_targets")
               for target in release[key]}
    require(
        policy["audit_config_sha256"] == digest(Path(__file__).with_name("pre-servo-deny.toml").read_bytes())
        and policy["cargo_deny"] == tools["cargo_deny"]
        and policy["rust"] == tools["rust"]
        and policy["advisory_db_revision"] == tools["advisory_db"]["revision"]
        and set(summary["targets"]) == targets
        and summary["dependency_audit_passed"] is False,
        "candidate policy, tool pins, targets, or audit verdict changed",
    )
    lock_sha256 = summary["after"]["lock_sha256"] if prefix == PREFIX else summary["lock_sha256"]
    lock_data = pinned(lock, lock_sha256)
    records = tomllib.loads(lock_data.decode())["package"]
    packages = {(item["name"], item["version"]): item for item in records}
    require(
        len(packages) == len(records)
        and (prefix != PREFIX or len(records) == summary["after"]["package_records"]),
        "candidate lock package count or identities disagree",
    )
    audit_sha256 = summary["audit_tar_sha256"] if prefix == PREFIX else summary["candidate_audit_sha256"]
    audit = pinned(report_dir / f"{prefix}-audit.tar.gz", audit_sha256)
    expected_logs = {"status", "advisories-sources.jsonl"} | {
        f"{target}.jsonl" for target in targets
    }
    # The pinned macOS tar contains AppleDouble records alongside the audit.
    mac_metadata = ({"._audit-after"} | {f"audit-after/._{name}" for name in expected_logs}
                    if prefix == PREFIX else frozenset())
    logs = archive_files(audit, archive_root, mac_metadata)
    require(set(logs) == expected_logs, "incomplete candidate audit logs")
    statuses = [line.split() for line in logs["status"].decode().splitlines()]
    require(len(statuses) == len(targets) + 1 and dict(statuses) == {
        "advisories-sources": "0",
        **{target: str(summary["targets"][target]["exit_status"]) for target in targets},
    }, "recorded audit statuses disagree")
    advisories = logs["advisories-sources.jsonl"]
    if prefix == PREFIX:
        require(
            digest(advisories) == summary["advisories_sources"]["raw_log_sha256"]
            and summary["advisories_sources"]["exit_status"] == 0,
            "candidate source or advisory audit evidence disagrees",
        )
    else:
        require(summary["advisories_sources_exit_status"] == 0
                and summary["verified_against_independent_source_reconstruction"]
                and summary.get("advisories_sources_log_sha256", digest(advisories)) == digest(advisories),
                "missing reconstructed source or audit evidence")

    rejections = defaultdict(set)
    direct_targets = set()
    for target in sorted(targets):
        recorded = summary["targets"][target]
        log = logs[f"{target}.jsonl"]
        require(digest(log) == recorded["raw_log_sha256"], f"audit log checksum mismatch: {target}")
        items = [json.loads(line) for line in log.splitlines()]
        require(
            items and items[-1]["type"] == "summary"
            and all(item["type"] == "diagnostic" for item in items[:-1]),
            f"incomplete audit log: {target}",
        )
        findings = [item["fields"] for item in items[:-1]
                    if item["fields"]["severity"] == "error" and item["fields"]["code"] == "rejected"]
        require(
            len(findings) == items[-1]["fields"]["licenses"]["errors"]
            == recorded["unchanged_license_rejections"] > 0
            and recorded["exit_status"] != 0,
            f"audit finding count or status disagrees: {target}",
        )
        for item in findings:
            node, = item["graphs"]
            identity = (node["Krate"]["name"], node["Krate"]["version"])
            require(identity in packages and target not in rejections[identity],
                    f"unexpected or repeated rejected package: {identity}")
            rejections[identity].add(target)
            if identity == DIRECT and any(
                parent["Krate"]["name"] == "cate-browser"
                and "servo" in packages["cate-browser", parent["Krate"]["version"]]["dependencies"]
                for parent in node["parents"]
            ) and any(label["span"] == "MPL-2.0" for label in item["labels"]):
                direct_targets.add(target)

    require(direct_targets == targets, "expected the direct Servo rejection on every release target")
    return packages, rejections, {**summary, "verified_audit_sha256": audit_sha256,
                                  "verified_lock_sha256": lock_sha256}


def locked_registry_archive(archive, package):
    name, version = package["name"], package["version"]
    require(package["source"] == REGISTRY, f"expected a locked registry package: {name} {version}")
    files = archive_files(pinned(archive, package["checksum"]), f"{name}-{version}")
    manifest = tomllib.loads(files["Cargo.toml"].decode())["package"]
    require((manifest["name"], manifest["version"]) == (name, version),
            f"packaged manifest identity disagrees with the lock: {name} {version}")
    return files, manifest


def registry_source_record(package, files, manifest):
    name, version = package["name"], package["version"]
    return {
        "name": name,
        "version": version,
        "archive_url": f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
        "archive_sha256": package["checksum"],
        "archive_regular_files": len(files),
        "packaged_manifest": {
            "path": "Cargo.toml",
            "sha256": digest(files["Cargo.toml"]),
            "license": manifest.get("license"),
            "license_file": manifest.get("license-file"),
        },
    }


def upstream_notice(files, manifest, notices_dir):
    vcs = json.loads(files[".cargo_vcs_info.json"])
    raw_path = vcs.get("path_in_vcs", "")
    path = PurePosixPath(raw_path)
    git = vcs.get("git", {})
    revision = git.get("sha1")
    repository = manifest.get("repository")
    license_expression = manifest.get("license")
    if (git != {"sha1": revision} or not re.fullmatch(r"[0-9a-f]{40}", revision or "")
            or ".." in path.parts or path.as_posix() != raw_path or "\\" in raw_path):
        return None
    if (manifest["name"], manifest["version"], repository, revision, license_expression, raw_path) == (
            "mozjs_sys", "153.6.0-1", "https://github.com/servo/mozjs/", MOZJS_REVISION,
            "MPL-2.0", "mozjs-sys"):
        # Servo's last vendor update for this archive named MOZILLA_CHANGESET.
        if notices_dir is None:
            return None
        notice = notices_dir / MOZJS_NOTICE_SHA256
        if not notice.exists() and not notice.is_symlink():
            return None
        require(digest(files["mozjs/LICENSE"]) == MOZJS_POINTER_SHA256,
                "SpiderMonkey license pointer no longer matches the Mozilla changeset")
        pinned(notice, MOZJS_NOTICE_SHA256)
        return {
            "url": f"{MOZILLA_SOURCE}/toolkit/content/license.html",
            "sha256": MOZJS_NOTICE_SHA256,
            "revision": revision,
            "path_in_vcs": raw_path,
            "mozilla_changeset": MOZILLA_CHANGESET,
            "pointer_url": f"{MOZILLA_SOURCE}/LICENSE",
            "pointer_sha256": MOZJS_POINTER_SHA256,
        }
    if (manifest["name"], manifest["version"], repository, revision, raw_path) == (
            "wr_glyph_rasterizer", "0.70.1", None, WEBRENDER_PATCHED_REVISION, "wr_glyph_rasterizer"):
        # The audited rasterizer archive shares the exact WebRender revision.
        repository = "https://github.com/servo/webrender"
    if (repository == "https://github.com/servo/servo" and revision == REVISION
            and license_expression == "MPL-2.0" and len(path.parts) > 1 and path.parts[0] == "components"):
        # The direct Servo check already pinned these notice bytes.
        sha256 = NOTICE_SHA256
    elif (sha256 := UPSTREAM_NOTICES.get((repository, revision, license_expression, raw_path))) is not None:
        if notices_dir is None:
            return None
        notice = notices_dir / sha256
        if not notice.exists() and not notice.is_symlink():
            return None
        pinned(notice, sha256)
    else:
        return None
    owner_repo = repository.removeprefix("https://github.com/")
    return {
        "url": f"https://raw.githubusercontent.com/{owner_repo}/{revision}/LICENSE",
        "sha256": sha256,
        "revision": revision,
        "path_in_vcs": raw_path,
    }


def embedded_mpl_notice(files, manifest, package, evidence, notices_dir):
    vcs = json.loads(files[".cargo_vcs_info.json"])
    source_path = evidence["archived_file"]
    source = files[source_path]
    require(
        (manifest.get("repository"), manifest.get("license"), package["checksum"], vcs)
        == (evidence["repository"], evidence["license_expression"], evidence["archive_sha256"], {
            "git": {"sha1": evidence["revision"]}, "path_in_vcs": evidence["path_in_vcs"],
        })
        and digest(source) == evidence["archived_file_sha256"]
        == evidence["upstream_file"]["sha256"],
        f"embedded MPL source differs from provenance: {package['name']}",
    )
    header = re.search(rb"/\* This Source Code Form is subject.*?\*/", source[:1000], re.S)
    require(
        header is not None and b"mozilla.org/MPL/2.0/" in header.group()
        and digest(header.group()) == evidence["embedded_mpl_notice_sha256"],
        f"embedded MPL header differs from provenance: {package['name']}",
    )
    pinned(notices_dir / MPL_TEXT_SHA256, MPL_TEXT_SHA256)
    result = {
        "source_path": source_path,
        "source_sha256": evidence["archived_file_sha256"],
        "header_sha256": evidence["embedded_mpl_notice_sha256"],
        "upstream_source_url": evidence["upstream_file"]["url"],
        "license_text_url": MPL_TEXT_URL,
        "license_text_sha256": MPL_TEXT_SHA256,
    }
    if (vendored := evidence.get("vendored_bsd_notice")) is not None:
        require(digest(files[vendored["path"]]) == vendored["sha256"],
                f"vendored BSD notice differs from provenance: {package['name']}")
        result["vendored_bsd_notice"] = {
            key: vendored[key] for key in ("path", "sha256", "upstream_url")
        }
    else:
        require(manifest["license"] == "MPL-2.0",
                f"embedded MPL header does not cover all license terms: {package['name']}")
    return result


def webdriver_release_notice(files, manifest, package, notices_dir):
    if (package["name"], package["version"]) != ("webdriver", "0.54.0") or notices_dir is None:
        return None
    provenance = notices_dir / WEBDRIVER_PROVENANCE_SHA256
    if not provenance.exists() and not provenance.is_symlink():
        return None
    evidence = json.loads(pinned(provenance, WEBDRIVER_PROVENANCE_SHA256))
    require(
        (package["name"], package["version"], package["checksum"], manifest.get("repository"),
         manifest.get("license"), json.loads(files[".cargo_vcs_info.json"]))
        == (evidence["name"], evidence["version"], evidence["archive_sha256"], evidence["repository"],
            evidence["license_expression"], evidence["archive_vcs"]),
        "WebDriver archive differs from the recorded release provenance",
    )
    authored = {path: digest(data) for path, data in files.items()
                if path not in evidence["cargo_generated_files"]}
    release = evidence["published_release"]
    require(authored == evidence["archive_author_files"]
            and release["all_author_files_match_both_revisions"] is True,
            "WebDriver author files differ from the official release snapshots")
    git = release["release_snapshots"]["release-commit"]
    hg = release["release_snapshots"]["mozilla-commit"]
    for path in ("LICENSE", "toolkit/content/license.html"):
        sha256 = git[path]["sha256"]
        require(sha256 == hg[path]["sha256"], f"WebDriver release notices differ: {path}")
        pinned(notices_dir / sha256, sha256)
    return {
        **git["toolkit/content/license.html"],
        "archive_vcs": evidence["archive_vcs"],
        "provenance_sha256": WEBDRIVER_PROVENANCE_SHA256,
        "published_release": release,
        "source_witness_sha256": authored[WEBDRIVER_NOTICE_WITNESS],
    }


def source_notices(files, manifest, notices_dir, package, embedded_pin):
    declared = manifest.get("license-file")
    if declared is not None:
        path = PurePosixPath(declared)
        require(
            path.parts and not path.is_absolute() and ".." not in path.parts
            and "\\" not in declared and path.as_posix() == declared,
            f"invalid packaged license-file path: {declared}",
        )
    notices = [
        {"path": path, "sha256": digest(data)}
        for path, data in sorted(files.items())
        if data.strip() and (path == declared or NOTICE_NAME.fullmatch(path))
    ]
    evidence = {
        "packaged_notices": notices,
        "declared_notice_missing": declared is not None and not files.get(declared, b"").strip(),
    }
    if not notices and declared is None and ".cargo_vcs_info.json" in files:
        if (notice := (upstream_notice(files, manifest, notices_dir)
                       or webdriver_release_notice(files, manifest, package, notices_dir))) is not None:
            evidence["upstream_notice"] = notice
        elif embedded_pin is not None:
            evidence["embedded_mpl_notice"] = embedded_mpl_notice(
                files, manifest, package, embedded_pin, notices_dir,
            )
    return evidence


def verify_registry_source(archive, package, notices_dir=None, embedded_pin=None):
    files, manifest = locked_registry_archive(archive, package)
    return {**registry_source_record(package, files, manifest),
            **source_notices(files, manifest, notices_dir, package, embedded_pin)}


def verify_patched_source(source, archive, package, snapshot, notices_dir=None, embedded_pin=None):
    require("source" not in package and source.is_dir() and not source.is_symlink(),
            f"expected a regular patched checkout: {source}")
    files = {}
    for entry in sorted(source.rglob("*")):
        require(not entry.is_symlink(), f"symbolic link in patched source: {entry}")
        if entry.is_dir():
            continue
        require(entry.is_file(), f"invalid patched source file: {entry}")
        files[entry.relative_to(source).as_posix()] = digest(entry.read_bytes())
    tree = digest(json.dumps(files, sort_keys=True, separators=(",", ":")).encode())
    require(len(files) == snapshot["source_files"] and tree == snapshot["source_tree_sha256"],
            f"patched source tree differs from audit: {source}")

    archived_package = {**package, "source": REGISTRY, "checksum": snapshot["archive_sha256"]}
    pristine, manifest = locked_registry_archive(archive, archived_package)
    modified = tomllib.loads((source / "Cargo.toml").read_text())["package"]
    require(all(modified.get(key) == manifest.get(key) for key in
                ("name", "version", "repository", "license", "license-file")),
            f"patched source license identity differs from the archive: {source}")
    notices = source_notices(pristine, manifest, notices_dir, archived_package, embedded_pin)
    for notice in notices["packaged_notices"]:
        require(files.get(notice["path"]) == notice["sha256"],
                f"patched source no longer carries archive notice: {notice['path']}")
    if "upstream_notice" in notices or "embedded_mpl_notice" in notices:
        require(files.get(".cargo_vcs_info.json") == digest(pristine[".cargo_vcs_info.json"]),
                f"patched source no longer carries archive revision: {source}")
    if (witness := notices.get("upstream_notice", {}).get("source_witness_sha256")) is not None:
        require(files.get(WEBDRIVER_NOTICE_WITNESS) == witness,
                f"patched source no longer carries the exact WebDriver license witness: {source}")
    if (notice := notices.get("embedded_mpl_notice")) is not None:
        require(files.get(notice["source_path"]) == notice["source_sha256"],
                f"patched source no longer carries the exact MPL header source: {source}")
        if (vendored := notice.get("vendored_bsd_notice")) is not None:
            require(files.get(vendored["path"]) == vendored["sha256"],
                    f"patched source no longer carries its vendored BSD notice: {source}")
    return {**registry_source_record(archived_package, pristine, manifest), **snapshot, **notices}


def has_source_notice(evidence):
    return bool(evidence.get("upstream_notice") or evidence.get("embedded_mpl_notice") or (
        evidence["packaged_notices"] and not evidence["declared_notice_missing"]
    ))


def verify_direct_source(archive, notice, package):
    require((package["name"], package["version"]) == DIRECT,
            "direct Servo is no longer the unmodified locked registry package")
    files, manifest = locked_registry_archive(archive, package)
    vcs = json.loads(files[".cargo_vcs_info.json"])
    require(
        (manifest["name"], manifest["version"], manifest["license"]) == (*DIRECT, "MPL-2.0")
        and vcs == {"git": {"sha1": REVISION}, "path_in_vcs": "components/servo"}
        and "lib.rs" in files and "Cargo.toml.orig" in files,
        "direct Servo archive identity, source revision, or required source entries disagree",
    )
    pinned(notice, NOTICE_SHA256)
    return {
        **registry_source_record(package, files, manifest),
        "source_revision": REVISION,
        "notice_url": NOTICE_URL,
        "notice_sha256": NOTICE_SHA256,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--notice", type=Path, required=True)
    parser.add_argument("--reports", type=Path, default=REPORTS)
    parser.add_argument("--candidate", choices=("itertools", "synstructure", "syn-final"), default="itertools")
    parser.add_argument(
        "--registry-archives", type=Path,
        help="Directory of exact locked .crate archives to check for packaged notices.",
    )
    parser.add_argument(
        "--upstream-notices", type=Path,
        help="Directory of pinned upstream notice files named by their SHA-256.",
    )
    parser.add_argument("--patched-sources", type=Path, help="Reconstructed candidate's servo-src directory.")
    parser.add_argument("--source-archives", type=Path, help="Pinned archives used to reconstruct path packages.")
    parser.add_argument(
        "--direct-only", action="store_true",
        help="Return success for the selected direct package check. Report all missing evidence.",
    )
    args = parser.parse_args()
    if ((args.patched_sources is None) != (args.source_archives is None)
            or (args.patched_sources and args.candidate == "itertools")):
        parser.error("patched source replay requires both directories and a Syn candidate")
    try:
        prefix = f"compatibility-{args.candidate}"
        lock = args.reports / f"{prefix}-candidate.Cargo.lock"
        packages, rejections, summary = candidate_rejections(lock, args.reports, prefix)
        selected = verify_direct_source(args.archive, args.notice, packages[DIRECT])
        if args.registry_archives is not None:
            require(args.registry_archives.is_dir(), f"missing registry archive directory: {args.registry_archives}")
        if args.upstream_notices is not None:
            require(args.upstream_notices.is_dir(), f"missing upstream notice directory: {args.upstream_notices}")
        embedded_pins = {}
        if args.candidate == "syn-final" and args.upstream_notices is not None:
            provenance = json.loads(pinned(
                args.reports / f"{prefix}-notice-provenance.json", EMBEDDED_MPL_PROVENANCE_SHA256,
            ))
            vendored = {row["package"]: row for row in json.loads(pinned(
                args.reports / f"{prefix}-vendored-notice-provenance.json",
                VENDORED_NOTICE_PROVENANCE_SHA256,
            )) if row["matches_archive"] and row["complete_bsd_3_clause_notice"]}
            embedded_pins = {
                (row["name"], row["version"]): {
                    **row, "vendored_bsd_notice": vendored.get(f"{row['name']}-{row['version']}"),
                }
                for row in provenance["packages"]
                if row.get("upstream_file", {}).get("matches_archive") is True
                and row["license_expression"] in ("MPL-2.0", "MPL-2.0 AND BSD-3-Clause")
            }
        verified_registry = []
        verified_patched = []
        missing = []
        for (name, version), targets in sorted(rejections.items()):
            if (name, version) == DIRECT:
                continue
            package = packages[name, version]
            embedded_pin = embedded_pins.get((name, version))
            required = "exact candidate source and notice"
            if package.get("source") == REGISTRY:
                required = "locked archive and notice"
                if args.registry_archives is not None:
                    archive = args.registry_archives / f"{name}-{version}.crate"
                    if archive.exists() or archive.is_symlink():
                        evidence = verify_registry_source(
                            archive, package, args.upstream_notices, embedded_pin,
                        )
                        verified_registry.append(evidence)
                        if has_source_notice(evidence):
                            continue
                        required = "upstream notice"
            elif args.patched_sources:
                key = f"{name}-{version}"
                evidence = verify_patched_source(
                    args.patched_sources / key, args.source_archives / f"{key}.crate", package,
                    summary["patched_packages"][key], args.upstream_notices, embedded_pin,
                )
                verified_patched.append(evidence)
                if has_source_notice(evidence):
                    continue
                required = "upstream notice for verified patched source"
            missing.append({
                "name": name,
                "version": version,
                "targets": sorted(targets),
                "required": required,
            })
        print(json.dumps({
            "schema": 4,
            "policy_passed": summary["dependency_audit_passed"],
            "audit_sha256": summary["verified_audit_sha256"],
            "lock_sha256": summary["verified_lock_sha256"],
            "selected_source_verified": selected,
            "verified_registry_archives": verified_registry,
            "verified_patched_sources": verified_patched,
            "missing_source_notice_evidence": missing,
        }, indent=2))
        if args.direct_only or not missing:
            return 0
        print(f"Servo release source evidence incomplete for {len(missing)} rejected packages", file=sys.stderr)
        return 1
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as error:
        print(f"Servo release source evidence failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
