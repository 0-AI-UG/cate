#!/usr/bin/env python3
"""Compare the pinned stable MELK source JAR with the Eclipse ELK release."""

import argparse
import base64
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import tarfile
import zipfile


ELK_PIN = Path(__file__).resolve().parents[2] / "assets/browser/diagrams/elk-source.json"
MELK_PIN = {
    "source": "https://repo.maven.apache.org/maven2/org/eclipse/elk/org.eclipse.elk.core.meta/"
              "0.12.0/org.eclipse.elk.core.meta-0.12.0-sources.jar",
    "bytes": 361907,
    "sha256": "bb006bf6dcdd6f33a90952fb9eac4bfecb400c74d16a178c8298e3b7adc29ed6",
}
MODULE = "org.eclipse.elk.core.meta"
NAMESPACE = MODULE.replace(".", "/") + "/"
MANIFEST = "META-INF/MANIFEST.MF"
LOCALIZATION = "OSGI-INF/l10n/bundle-src.properties"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_pin(path, pin):
    with path.open("rb") as file:
        contents = file.read(pin["bytes"] + 1)
    require(
        len(contents) == pin["bytes"] and hashlib.sha256(contents).hexdigest() == pin["sha256"],
        f"{path.name} differs from its pin",
    )
    return contents


def read_jar(contents, version):
    with zipfile.ZipFile(io.BytesIO(contents)) as archive:
        names = [member.filename for member in archive.infolist() if not member.is_dir()]
        require(len(names) == len(set(names)), "duplicate JAR member")
        files = {name: archive.read(name) for name in names}
    manifest = files[MANIFEST].decode().replace("\r\n", "\n").replace("\n ", "")
    sections = manifest.strip().split("\n\n")
    fields = dict(line.split(": ", 1) for line in sections[0].splitlines())
    require(
        fields["Bundle-SymbolicName"] == MODULE + ".source"
        and fields["Bundle-Version"] == version,
        "MELK JAR manifest has unexpected release coordinates",
    )
    expected = {name for name in files if name.startswith(NAMESPACE)} | {LOCALIZATION}
    require(
        set(files) == expected | {MANIFEST, "META-INF/ECLIPSE_.SF", "META-INF/ECLIPSE_.RSA"},
        "unexpected source JAR members",
    )
    checked = set()
    for section in sections[1:]:
        fields = dict(line.split(": ", 1) for line in section.splitlines())
        name = fields["Name"]
        require(name in expected - checked, f"unexpected or duplicate digest for {name}")
        require(
            base64.b64decode(fields["SHA-256-Digest"], validate=True)
            == hashlib.sha256(files[name]).digest(),
            f"JAR manifest digest differs for {name}",
        )
        checked.add(name)
    require(checked == expected, "JAR manifest omits source members")
    return files, len(checked)


def compare(release, jar, release_pin):
    files, checked_count = read_jar(jar, release_pin["version"])
    root = f"elk-{release_pin['revision']}/plugins/{MODULE}/"
    matches = {}
    with tarfile.open(fileobj=io.BytesIO(release), mode="r:gz") as archive:
        for member in archive:
            if not member.isfile() or not member.name.startswith(root):
                continue
            source_root, _, name = member.name.removeprefix(root).partition("/")
            if source_root not in {"src", "src-gen"} or not name.startswith(NAMESPACE):
                continue
            require(name not in matches, f"duplicate release source {name}")
            data = archive.extractfile(member).read()
            require(files.get(name) == data, f"MELK release source differs for {name}")
            matches[name] = {"root": source_root, "sha256": hashlib.sha256(data).hexdigest()}

    generated = {}
    for name, match in matches.items():
        if match["root"] != "src" or not name.endswith(".xtend"):
            continue
        java = str(PurePosixPath(name).with_suffix(".java"))
        path = PurePosixPath(java)
        trace = str(path.with_name(f".{path.name}._trace"))
        require(files.get(java) and name.encode() in files.get(trace, b""),
                f"missing Java output or trace source reference for {name}")
        generated[name] = {member: hashlib.sha256(files[member]).hexdigest()
                           for member in (java, trace)}
    jar_only = {name for name in files if name.startswith(NAMESPACE)} - set(matches)
    require(jar_only == {member for pair in generated.values() for member in pair},
            "unaccounted MELK JAR sources")
    return {
        "release_archive": release_pin,
        "stable_melk_source_jar": MELK_PIN,
        "manifest_members_checked": checked_count,
        "byte_matched_release_members": matches,
        "jar_only_java_and_trace_pairs": generated,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("jar", type=Path)
    args = parser.parse_args()
    try:
        pin = json.loads(ELK_PIN.read_bytes())["eclipse_elk_candidate"]
        result = compare(read_pin(args.release, pin), read_pin(args.jar, MELK_PIN), pin)
    except (OSError, ValueError, KeyError, tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"MELK source lineage: {error}\n")
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
