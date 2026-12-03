#!/usr/bin/env python3
"""Stage and inventory pinned ELK sources for the Mermaid packaging review."""

import argparse
import base64
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import re
import sys
import tarfile
import tempfile

sys.dont_write_bytecode = True
from stage import HERE, output_path, pinned_members, sha256


GENERATED = (
    "lib/elk.bundled.js",
    "lib/elk-worker.js",
    "lib/elk-worker.min.js",
    "lib/main.js",
    "lib/elk-api.js",
    "LICENSE.md",
)
SLSA = "https://slsa.dev/provenance/v1"
VLQ = {character: index for index, character in enumerate(
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
)}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_pinned(path, pin):
    with path.open("rb") as source:
        data = source.read(pin["bytes"] + 1)
    require(len(data) == pin["bytes"] and sha256(data) == pin["sha256"], f"{path.name} differs from its pin")
    return data


def member(archive, path):
    info = archive.getmember(path)
    require(info.isfile(), f"expected a regular archive member: {path}")
    return archive.extractfile(info).read()


def npm_source(package, meta, attestation, pin):
    version = pin["elkjs_version"]
    npm = pin["elkjs_npm"]
    digest = hashlib.sha512(package)
    require(
        meta["name"] == "elkjs" and meta["version"] == version
        and meta["gitHead"] == pin["elkjs_revision"]
        and meta["repository"]["url"] == "git+https://github.com/kieler/elkjs.git"
        and meta["dist"]["tarball"] == npm["source"]
        and meta["dist"]["integrity"] == npm["integrity"]
        and meta["dist"]["attestations"]["url"] == pin["publish_attestations"]["source"]
        and npm["integrity"] == "sha512-" + base64.b64encode(digest.digest()).decode(),
        "ElkJS npm metadata differs from the pinned release",
    )
    envelopes = [
        item["bundle"]["dsseEnvelope"]["payload"]
        for item in json.loads(attestation)["attestations"] if item["predicateType"] == SLSA
    ]
    require(len(envelopes) == 1, "expected one recorded npm provenance statement")
    statement = json.loads(base64.b64decode(envelopes[0], validate=True))
    require(
        statement["predicateType"] == SLSA
        and statement["subject"] == [{"name": f"pkg:npm/elkjs@{version}", "digest": {"sha512": digest.hexdigest()}}],
        "npm provenance subject differs from the package",
    )
    definition = statement["predicate"]["buildDefinition"]
    workflow = definition["externalParameters"]["workflow"]
    materials = definition["resolvedDependencies"]
    require(
        workflow["path"] == ".github/workflows/publish.yml"
        and materials == [{
            "uri": f"git+https://github.com/kieler/elkjs@refs/tags/{version}",
            "digest": {"gitCommit": pin["elkjs_revision"]},
        }],
        "npm provenance workflow or materials differ",
    )
    return {"workflow": workflow, "resolved_dependencies": materials}


def mapped_segments(mappings, target):
    source = 0
    count = 0
    lines = []
    for line_number, line in enumerate(mappings.split(";"), start=1):
        before = count
        for segment in line.split(","):
            fields = []
            value = shift = 0
            for character in segment:
                digit = VLQ[character]
                value |= (digit & 31) << shift
                if digit & 32:
                    shift += 5
                else:
                    fields.append(-(value >> 1) if value & 1 else value >> 1)
                    value = shift = 0
            require(not shift and len(fields) in {0, 1, 4, 5}, "invalid Mermaid source-map segment")
            if len(fields) > 1:
                source += fields[1]
                count += source == target
        if count != before:
            lines.append(line_number)
    require(count > 0, "shipped Mermaid output has no mappings to ElkJS")
    return {"generated_segments": count, "generated_line_span": [lines[0], lines[-1]], "generated_lines": len(lines)}


def mermaid_input(path, pin, bundle):
    mermaid = json.loads((HERE / "mermaid.json").read_bytes())
    map_name = "dist/mermaid.min.js.map"
    script_name = "dist/mermaid.min.js"
    members = {name: mermaid["members"][name] for name in (map_name, script_name)}
    input_files = pinned_members(path, mermaid["archive"], members)
    source = json.loads(input_files[map_name])
    version = pin["elkjs_version"]
    relevant = [(name, text) for name, text in zip(source["sources"], source["sourcesContent"], strict=True)
                if re.search(r"/node_modules/elkjs/", name)]
    require(
        len(relevant) == 1
        and relevant[0][0].endswith(f"/.pnpm/elkjs@{version}/node_modules/elkjs/lib/elk.bundled.js")
        and relevant[0][1].encode() == bundle,
        "Mermaid's ELK source-map input differs from pinned ElkJS",
    )
    mapped_input = relevant[0][0]
    return {
        "mapped_input": mapped_input,
        "source_map_sha256": mermaid["members"][map_name],
        "bundle_sha256": mermaid["members"][script_name],
        **mapped_segments(source["mappings"], source["sources"].index(mapped_input)),
    }


def gradle_inputs(gradle):
    active = "\n".join(line for line in gradle.splitlines() if not line.lstrip().startswith("//"))
    folders = re.findall(r'"\$\{elkRepo\}/(plugins/[^"]+/src)"', active)
    require(len(folders) == len(set(folders)) == 10, "expected ten ELK copy roots")
    copy = active.split("task copyElk(type: Copy)", 1)[1].split("task copyEmul(type: Copy)", 1)[0]
    suffixes = re.findall(r'include "\*\*/\*\.(\w+)"', copy)
    exclusions = re.findall(r'exclude "\*\*/([^"]+)"', copy)
    require(suffixes == ["java", "xtend", "melk"] and len(exclusions) == 9, "ELK copy selection changed")
    versions = dict(re.findall(r"^\s*(\w+):\s*'([0-9][^']*)',", active, re.MULTILINE))
    languages = re.findall(r'\bxtextLanguages "([^"]+)"', active)
    gwt = re.findall(r'\bgwt "([^"]+)"', active)
    dependencies = [re.sub(r"\$versions\.(\w+)", lambda match: versions[match[1]], coordinate)
                    for coordinate in languages + gwt]
    return folders, suffixes, exclusions, dependencies


def eclipse_sources(candidate, pin, folders, suffixes, exclusions):
    anchor = f"elk-{pin['revision']}/"
    files = {}
    with tarfile.open(fileobj=io.BytesIO(candidate), mode="r:gz") as source:
        notices = {name: sha256(member(source, anchor + name)) for name in ("LICENSE.md", "NOTICE.md")}
        for info in source:
            path = info.name.removeprefix(anchor)
            if (not info.isfile() or not info.name.startswith(anchor)
                or PurePosixPath(path).suffix[1:] not in suffixes
                or any(path.endswith("/" + name) for name in exclusions)):
                continue
            if any(path.startswith(folder + "/") for folder in folders):
                require(path not in files, f"duplicate ELK source {path}")
                files[path] = sha256(source.extractfile(info).read())
    counts = {folder: sum(path.startswith(folder + "/") for path in files) for folder in folders}
    require(all(counts.values()), "an ELK copy root contains no eligible sources")
    return {"copy_counts": counts, "files": files, "notices": notices}


def stage(args, pin):
    package = read_pinned(args.elkjs_npm, pin["elkjs_npm"])
    attestations = read_pinned(args.attestations, pin["publish_attestations"])
    metadata = json.loads(args.npm_metadata.read_bytes())
    publication = npm_source(package, metadata, attestations, pin)
    elkjs = read_pinned(args.elkjs_source, pin["elkjs_source"])
    eclipse = read_pinned(args.eclipse_elk_source, pin["eclipse_elk_candidate"])
    anchor = f"elkjs-{pin['elkjs_revision']}/"
    with (
        tarfile.open(fileobj=io.BytesIO(package), mode="r:gz") as npm,
        tarfile.open(fileobj=io.BytesIO(elkjs), mode="r:gz") as source,
    ):
        generated = {}
        for path in GENERATED:
            data = member(npm, "package/" + path)
            require(data == member(source, anchor + path), f"ElkJS tagged source differs from npm: {path}")
            generated[path] = data
        bundle = generated["lib/elk.bundled.js"]
        embedded = bundle.find(generated["lib/elk-worker.min.js"])
        require(embedded >= 0, "browser bundle lacks the exact minified ELK worker")
        adapter_files = {
            entry.name.removeprefix(anchor): sha256(source.extractfile(entry).read())
            for entry in source if entry.isfile() and entry.name.startswith(anchor + "src/")
        }
        gradle = member(source, anchor + "build.gradle").decode()
        publish = member(source, anchor + ".github/workflows/publish.yml").decode()
        require("- run: npm publish" in publish and "npm run build" not in publish, "tagged workflow no longer publishes prebuilt files")
        ci = member(source, anchor + ".github/workflows/ci.yml").decode()
        require("repository: eclipse/elk\n        ref: master" in ci, "recorded CI checkout policy changed")
        folders, suffixes, exclusions, dependencies = gradle_inputs(gradle)
        require("org.eclipse.elk:org.eclipse.elk.core.meta:0.12.0-SNAPSHOT" in dependencies, "ELK generator coordinate changed")

    release_inventory = eclipse_sources(eclipse, pin["eclipse_elk_candidate"], folders, suffixes, exclusions)
    inventory = {
        "mermaid": mermaid_input(args.mermaid, pin, bundle),
        "publication": publication,
        "elkjs_source": pin["elkjs_source"],
        "elkjs_revision": pin["elkjs_revision"],
        "elkjs_generated_and_notice_sha256": {path: sha256(data) for path, data in generated.items()},
        "minified_worker_bundle_offset": embedded,
        "elkjs_editable_source_sha256": adapter_files,
        "gradle_dependencies": dependencies,
        "gradle_exclusions": exclusions,
        "eclipse_elk_candidate": pin["eclipse_elk_candidate"],
        "eclipse_elk_inventory": release_inventory,
        "remaining_build_inputs": [
            "the exact Eclipse ELK checkout used to build the committed worker",
            "the resolved org.eclipse.elk.core.meta:0.12.0-SNAPSHOT artifact",
            "the source and notices for code compiled from GWT runtime dependencies",
        ],
    }
    if args.historical_elk_source is not None:
        historical = pin["eclipse_elk_historical_master"]
        data = read_pinned(args.historical_elk_source, historical)
        historic_inventory = eclipse_sources(data, historical, folders, suffixes, exclusions)
        require(historic_inventory == release_inventory, "historical ELK source inventory differs from the release")
        inventory["eclipse_elk_historical_master"] = {
            "archive": historical,
            "matches_release_sources_and_notices": True,
        }
    output = output_path(args.output)
    encoded = (json.dumps(inventory, indent=2, sort_keys=True) + "\n").encode()
    with tempfile.TemporaryDirectory(prefix="elk-source-review-", dir=output.parent) as work:
        staged = Path(work) / "sources"
        staged.mkdir()
        (staged / "elkjs-source.tar.gz").write_bytes(elkjs)
        (staged / "eclipse-elk-release-candidate.tar.gz").write_bytes(eclipse)
        (staged / "inventory.json").write_bytes(encoded)
        output.mkdir()
        try:
            staged.rename(output / "sources")
        except OSError:
            output.rmdir()
            raise
    return {"files": len(inventory["eclipse_elk_inventory"]["files"]), "inventory_sha256": sha256(encoded)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("mermaid", "elkjs_npm", "npm_metadata", "attestations", "elkjs_source", "eclipse_elk_source"):
        parser.add_argument(name, type=Path)
    parser.add_argument(
        "--historical-elk-source", type=Path,
        help="compare the pinned contemporaneous ELK master archive with the source release",
    )
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        pin = json.loads((HERE / "elk-source.json").read_bytes())
        require(pin["schema"] == 1, "unsupported ELK source schema")
        print(json.dumps(stage(args, pin), sort_keys=True))
    except (OSError, ValueError, KeyError, IndexError, tarfile.TarError) as error:
        print(f"ELK source inventory: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
