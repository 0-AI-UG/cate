#!/usr/bin/env python3
"""Extract exact policy findings from a complete saved Servo candidate audit."""

import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[2]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"))


def audit_log(directory, recorded, checks):
    name = recorded["log"]
    require(Path(name).name == name, f"invalid audit log name: {name}")
    path = directory / name
    records = [
        json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()
    ]
    require(
        records and records[-1]["type"] == "summary"
        and all(record["type"] == "diagnostic" for record in records[:-1])
        and recorded["summary_present"] is True,
        f"{name}: expected a complete audit with one final summary",
    )
    summary = records[-1]["fields"]
    require(set(summary) == set(checks), f"{name}: unexpected audit checks")
    errors = [
        record["fields"]
        for record in records[:-1]
        if record["fields"]["severity"] == "error"
    ]
    require(
        Counter(error["code"] for error in errors) == recorded["errors_by_code"]
        and sum(summary[check]["errors"] for check in checks) == len(errors),
        f"{name}: audit error counts disagree",
    )
    return path, summary, errors


def package(node, packages):
    crate = node["Krate"]
    identity = (crate["name"], crate["version"])
    require(identity in packages, f"audit package absent from lock: {identity}")
    return {"name": identity[0], "version": identity[1]}


def depends_on(parent, child):
    return any(
        name == child["name"] and (not details or details[0] == child["version"])
        for name, *details in (dependency.split() for dependency in parent.get("dependencies", []))
    )


def dependency(node, packages):
    child = package(node, packages)
    parents = []
    for parent_node in node.get("parents", []):
        parent = package(parent_node, packages)
        locked = packages[parent["name"], parent["version"]]
        require(depends_on(locked, child), f"audit edge absent from lock: {parent} -> {child}")
        parents.append({**parent, "kind": parent_node["Krate"].get("kind", "normal")})
    return {
        **child,
        "parents": sorted(parents, key=lambda parent: (parent["name"], parent["version"], parent["kind"])),
    }


def findings(directory, recorded, packages):
    path, summary, errors = audit_log(directory, recorded, ("bans", "licenses"))
    licenses = []
    duplicates = []
    for error in errors:
        nodes = [dependency(node, packages) for node in error["graphs"]]
        if error["code"] == "rejected":
            terms = sorted({
                label["span"] for label in error["labels"]
                if label["message"] == "rejected: license is not explicitly allowed"
            })
            expressions = [
                label["span"] for label in error["labels"] if not label["message"]
            ]
            require(len(nodes) == len(expressions) == 1 and terms, f"{path}: invalid license finding")
            licenses.append({**nodes[0], "expression": expressions[0], "rejected_terms": terms})
        elif error["code"] == "duplicate":
            names = {node["name"] for node in nodes}
            versions = {node["version"] for node in nodes}
            require(len(names) == 1 and len(versions) == len(nodes) > 1, f"{path}: invalid duplicate finding")
            duplicates.append({
                "name": nodes[0]["name"],
                "versions": sorted(nodes, key=lambda node: node["version"]),
            })
        else:
            raise ValueError(f"{path}: unclassified audit error {error['code']}")
    exit_status = recorded["exit_status"]
    require(
        summary["licenses"]["errors"] == len(licenses)
        and summary["bans"]["errors"] == len(duplicates)
        and isinstance(exit_status, int) and exit_status >= 0
        and (exit_status == 0) == (not errors),
        f"{path}: bans or license counts disagree with audit status",
    )
    return {
        "log_sha256": digest(path),
        "exit_status": exit_status,
        "license_rejections": sorted(licenses, key=lambda item: (item["name"], item["version"])),
        "rejected_term_counts": dict(Counter(term for item in licenses for term in item["rejected_terms"])),
        "duplicate_groups": sorted(duplicates, key=lambda item: item["name"]),
    }


def assess(audit, lock):
    recorded = read_json(audit)
    tools = read_json(ROOT / "config/tools.json")
    release = read_json(ROOT / "config/release.json")
    patch = Path(__file__).with_name("vello-cpu-0.4-canvas.patch")
    require(recorded["tool"] == f"cargo-deny {tools['cargo_deny']}", "cargo-deny pin changed")
    require(recorded["rust"].split()[:2] == ["rustc", tools["rust"]], "Rust pin changed")
    require(recorded["advisory_db_revision"] == tools["advisory_db"]["revision"], "advisory database pin changed")
    require(recorded["audit_config_sha256"] == digest(ROOT / "deny.toml"), "deny policy digest mismatch")
    require(recorded["candidate_lock_sha256"] == digest(lock), "candidate lock digest mismatch")
    require(recorded["canvas_source_patch_sha256"] == digest(patch), "Canvas source patch digest mismatch")
    require(recorded["lock_and_advisory_snapshot_unchanged"] is True, "candidate audit inputs changed in use")
    package_list = tomllib.loads(lock.read_text(encoding="utf-8"))["package"]
    packages = {(item["name"], item["version"]): item for item in package_list}
    require(len(packages) == len(package_list) == recorded["lock_package_records"], "candidate lock package count mismatch")
    registry_count = sum(item.get("source", "").startswith("registry+") for item in package_list)
    require(registry_count == recorded["registry_archives_verified"], "registry archive count mismatch")
    targets = set(release["desktop_targets"] + release["engine_targets"] + release["mobile_targets"])
    require(set(recorded["candidate_targets"]) == targets, "candidate audit targets differ from release targets")
    advisory_source = recorded["candidate_advisories_sources"]
    path, _, errors = audit_log(audit.parent, advisory_source, ("advisories", "sources"))
    require(not errors and advisory_source["exit_status"] == 0, "candidate advisories and sources did not pass")

    results = {}
    used_logs = {path.name}
    for target, target_audit in sorted(recorded["candidate_targets"].items()):
        log = target_audit["log"]
        require(log.endswith(f"-{target}.jsonl") and log not in used_logs, f"{target}: invalid target log")
        used_logs.add(log)
        results[target] = findings(audit.parent, target_audit, packages)
    browsers = [item for item in package_list if item["name"] == "cate-browser"]
    require(len(browsers) == 1, "candidate lock must have one cate-browser package")
    servo_roots = [
        item for item in package_list
        if item["name"] == "servo" and depends_on(browsers[0], item)
    ]
    require(len(servo_roots) == 1, "candidate lock must link cate-browser to exactly one Servo version")
    servo = servo_roots[0]
    direct_rejections = [
        target for target, result in results.items()
        if any(item["name"] == servo["name"] and item["version"] == servo["version"]
               and any(parent["name"] == "cate-browser" for parent in item["parents"])
               for item in result["license_rejections"])
    ]
    return {
        "dependency_audit_passed": all(result["exit_status"] == 0 for result in results.values()),
        "candidate_audit_sha256": digest(audit),
        "candidate_lock_sha256": recorded["candidate_lock_sha256"],
        "audit_config_sha256": recorded["audit_config_sha256"],
        "advisory_db_revision": recorded["advisory_db_revision"],
        "advisories_sources_log_sha256": digest(path),
        "direct_servo_dependency": {
            "version": servo["version"],
            "source": servo["source"],
            "checksum": servo["checksum"],
            "license_rejected_on": direct_rejections,
        },
        "targets": results,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--audit", type=Path, required=True)
    parser.add_argument("--lock", type=Path, required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(assess(args.audit, args.lock), indent=2, sort_keys=True))
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"invalid Servo audit evidence: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
