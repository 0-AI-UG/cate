#!/usr/bin/env python3
"""Recreate the font-aligned Servo probe and compose its follow-up patches."""

import argparse
import hashlib
import json
import shutil
import subprocess
import tarfile
import tomllib
from pathlib import Path


FIXTURE = Path(__file__).resolve().parent
ROOT = FIXTURE.parents[1]
REPORTS = ROOT / "reports/servo-embedding-probe"
BASELINE_LOCK = REPORTS / "compatibility-workspace-icu21-svg-font.Cargo.lock"
PATCHES = {
    "ipc-uuid.patch": {"ipc-channel": "0.23.1"},
    "mach2-0.6.patch": {"servo-base": "0.8.0", "servo-profile": "0.8.0"},
    "env-logger-jiff.patch": {"env_logger": "0.11.12"},
    "petgraph-hashbrown.patch": {"petgraph": "0.8.3"},
    "sea-query-heck.patch": {"sea-query-derive": "1.0.0"},
    "webdriver-dependencies.patch": {"webdriver": "0.54.0"},
}
BASELINE_PACKAGES = {
    "sea-query-rusqlite": "0.8.0",
    "servo-canvas": "0.8.0",
    "servo-malloc-size-of": "0.8.0",
    "servo-net": "0.8.0",
    "servo-net-traits": "0.8.0",
    "servo-script": "0.8.0",
    "servo-storage": "0.8.0",
    "webrender": "0.70.1",
}
ALIGNMENT_PACKAGES = {
    name: version for packages in PATCHES.values() for name, version in packages.items()
}
DIGEST_PACKAGES = {"headers": "0.4.2", "content-security-policy": "0.9.0"}
CORETEXT_PACKAGES = {"wr_glyph_rasterizer": "0.70.1"}
CORETEXT_EVIDENCE = REPORTS / "compatibility-coretext-glyph.json"
FONTCONFIG_PACKAGES = {"fontconfig-parser": "0.5.8"}
BINDGEN_PACKAGES = {"bindgen": "0.72.1"}
BINDGEN_REVISION = "d874de8d646d9b8a3e7ba2db2bcd52f2fba8f1f5"
FONTCONFIG_LOCK = REPORTS / "compatibility-fontconfig-candidate.Cargo.lock"
CEXPR_PACKAGES = {"cexpr": "0.6.0"}
CEXPR_REVISION = "c7ccdfbc37b508cfda1171ab4f89afaeb72e82f3"
BINDGEN_LOCK = REPORTS / "compatibility-bindgen-candidate.Cargo.lock"
CEXPR_LOCK = REPORTS / "compatibility-cexpr-candidate.Cargo.lock"
DARLING_PACKAGES = {"stylo_derive": "0.23.0", "to_shmem_derive": "0.3.0"}
DARLING_LOCK = REPORTS / "compatibility-darling-candidate.Cargo.lock"
STYLO_RAND_PACKAGES = {"stylo": "0.23.0"}
STYLO_REVISION = "2dca34592ced37c6aa01733e94206a767194cf9d"
STYLO_RAND_LOCK = REPORTS / "compatibility-stylo-rand-candidate.Cargo.lock"
ITERTOOLS_PACKAGES = {"servo-fonts": "0.8.0", "servo-layout": "0.8.0"}
ITERTOOLS_LOCK = REPORTS / "compatibility-itertools-candidate.Cargo.lock"
SERVO_REVISION = "4e136d8ef31b7c4748fbfac606ca463f3efd7537"
GPUI_HTML_PACKAGES = {
    "html5ever": "0.40.1",
    "markup5ever": "0.40.0",
    "tendril": "0.5.1",
}
GPUI_RCDOM = "markup5ever_rcdom-0.40.1+unofficial"
GPUI_RCDOM_SHA256 = "64206f12eb431c03d9b6f293846f8b0517578905b6c0cac266aa52f09c11ad7c"
GPUI_HTML_LOCK = REPORTS / "compatibility-gpui-html-candidate.Cargo.lock"
SYNSTRUCTURE_OWNERS = {
    "malloc_size_of_derive": "0.1.3",
    "peek-poke-derive": "0.3.0",
    "servo-config-macro": "0.8.0",
    "servo-deny-public-fields": "0.8.0",
    "servo-jstraceable-derive": "0.8.0",
}
SYNSTRUCTURE_SMOKE_PACKAGES = {**SYNSTRUCTURE_OWNERS, "peek-poke": "0.3.0"}
SYNSTRUCTURE_LOCK = REPORTS / "compatibility-synstructure-candidate.Cargo.lock"
SYN_OWNERS_LOCK = REPORTS / "compatibility-syn-owners-candidate.Cargo.lock"
FINAL_SYN_LOCK = REPORTS / "compatibility-syn-final-candidate.Cargo.lock"
SERVO_SYN_OWNERS = {
    "servo-dom-struct": "0.8.0",
    "servo-media-derive": "0.8.0",
    "servo-tracing": "0.8.0",
}
WINDOWS_SYN_OWNERS = {
    "windows-implement": ("0.57.0", "0.58.0", "0.60.2"),
    "windows-interface": ("0.57.0", "0.58.0", "0.59.3"),
}
PRETTYPLEASE_SYN3 = "prettyplease-0.3.0"
PRETTYPLEASE_SYN3_SHA256 = "2bfe0f4c752e450fc2faf62654f1c134747922825d5b04ca717b8874f41a40c0"


def archive_pins():
    font = json.loads((REPORTS / "compatibility-font-lock-replay.json").read_text())
    audit = json.loads((REPORTS / "compatibility-canvas-pinned-audit.json").read_text())
    if digest(BASELINE_LOCK) != audit["candidate_lock_sha256"]:
        raise ValueError("retained font-aligned lock checksum differs from its audit")
    lock = tomllib.loads(BASELINE_LOCK.read_text())
    registry = {
        f"{pkg['name']}-{pkg['version']}": pkg["checksum"]
        for pkg in lock["package"]
        if pkg.get("source") == "registry+https://github.com/rust-lang/crates.io-index"
    }
    pins = {}
    for name, version in BASELINE_PACKAGES.items():
        archive = font["input_archives"][f"{name}-{version}"]
        pins[f"{name}-{version}"] = {
            "url": archive["url"],
            "sha256": archive["sha256"],
        }
    for name, version in ALIGNMENT_PACKAGES.items():
        key = f"{name}-{version}"
        pins[key] = {
            "url": f"https://static.crates.io/crates/{name}/{key}.crate",
            "sha256": registry[key],
        }
    return pins


def digest_archive_pins():
    lock_path = REPORTS / "compatibility-composed-candidate.Cargo.lock"
    previous = json.loads((REPORTS / "compatibility-composed-summary.json").read_text())
    if digest(lock_path) != previous["composed"]["lock_sha256"]:
        raise ValueError("composed lock checksum differs from its audit")
    lock = tomllib.loads(lock_path.read_text())
    pins = {}
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if DIGEST_PACKAGES.get(name) == version:
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def coretext_archive_pins():
    evidence = json.loads(CORETEXT_EVIDENCE.read_text())
    lock_path = REPORTS / "compatibility-digest-candidate.Cargo.lock"
    previous = json.loads((REPORTS / "compatibility-digest-summary.json").read_text())
    if digest(lock_path) != previous["aligned"]["lock_sha256"]:
        raise ValueError("digest-aligned lock checksum differs from its audit")
    lock = tomllib.loads(lock_path.read_text())
    package = next(pkg for pkg in lock["package"] if pkg["name"] == "wr_glyph_rasterizer")
    if (
        package["version"] != CORETEXT_PACKAGES["wr_glyph_rasterizer"]
        or package["checksum"] != evidence["archive"]["sha256"]
    ):
        raise ValueError("glyph probe archive differs from the digest-aligned lock")
    return {f"{package['name']}-{package['version']}": evidence["archive"]}


def fontconfig_archive_pins():
    lock_path = REPORTS / "compatibility-coretext-composed-candidate.Cargo.lock"
    previous = json.loads((REPORTS / "compatibility-coretext-composed-summary.json").read_text())
    if digest(lock_path) != previous["aligned"]["lock_sha256"]:
        raise ValueError("CoreText-aligned lock checksum differs from its audit")
    lock = tomllib.loads(lock_path.read_text())
    pins = {}
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if FONTCONFIG_PACKAGES.get(name) == version or name == "roxmltree":
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def bindgen_archive_pins():
    previous = json.loads((REPORTS / "compatibility-fontconfig-summary.json").read_text())
    if digest(FONTCONFIG_LOCK) != previous["aligned"]["lock_sha256"]:
        raise ValueError("Fontconfig-aligned lock checksum differs from its audit")
    lock = tomllib.loads(FONTCONFIG_LOCK.read_text())
    pins = {}
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if BINDGEN_PACKAGES.get(name) == version or name in ("itertools", "shlex"):
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def cexpr_archive_pins():
    previous = json.loads((REPORTS / "compatibility-bindgen-summary.json").read_text())
    if digest(BINDGEN_LOCK) != previous["aligned"]["lock_sha256"]:
        raise ValueError("Bindgen-aligned lock checksum differs from its audit")
    lock = tomllib.loads(BINDGEN_LOCK.read_text())
    pins = {}
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if CEXPR_PACKAGES.get(name) == version or name == "nom":
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def darling_archive_pins():
    previous = json.loads((REPORTS / "compatibility-cexpr-summary.json").read_text())
    if digest(CEXPR_LOCK) != previous["aligned"]["lock_sha256"]:
        raise ValueError("cexpr-aligned lock checksum differs from its audit")
    lock = tomllib.loads(CEXPR_LOCK.read_text())
    pins = {}
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if DARLING_PACKAGES.get(name) == version:
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def stylo_rand_archive_pins():
    previous = json.loads((REPORTS / "compatibility-darling-summary.json").read_text())
    if digest(DARLING_LOCK) != previous["aligned"]["lock_sha256"]:
        raise ValueError("Darling-aligned lock checksum differs from its audit")
    lock = tomllib.loads(DARLING_LOCK.read_text())
    pins = {}
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if STYLO_RAND_PACKAGES.get(name) == version or name == "rand":
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def itertools_archive_pins():
    previous = json.loads((REPORTS / "compatibility-stylo-rand-summary.json").read_text())
    if digest(STYLO_RAND_LOCK) != previous["after"]["lock_sha256"]:
        raise ValueError("Stylo Rand-aligned lock checksum differs from its audit")
    lock = tomllib.loads(STYLO_RAND_LOCK.read_text())
    pins = {}
    for package in lock["package"]:
        name, version = package["name"], package["version"]
        if ITERTOOLS_PACKAGES.get(name) == version or name == "itertools":
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def gpui_html_archive_pins():
    previous = json.loads((REPORTS / "compatibility-itertools-summary.json").read_text())
    if digest(ITERTOOLS_LOCK) != previous["after"]["lock_sha256"]:
        raise ValueError("Itertools-aligned lock checksum differs from its audit")
    lock = tomllib.loads(ITERTOOLS_LOCK.read_text())
    registry = {
        (pkg["name"], pkg["version"]): pkg["checksum"]
        for pkg in lock["package"]
        if pkg.get("source") == "registry+https://github.com/rust-lang/crates.io-index"
    }
    pins = {}
    for name, version in GPUI_HTML_PACKAGES.items():
        key = f"{name}-{version}"
        pins[key] = {
            "url": f"https://static.crates.io/crates/{name}/{key}.crate",
            "sha256": registry[(name, version)],
        }
    pins[GPUI_RCDOM] = {
        "url": "https://static.crates.io/crates/markup5ever_rcdom/"
        "markup5ever_rcdom-0.40.1%2Bunofficial.crate",
        "sha256": GPUI_RCDOM_SHA256,
    }
    return pins


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def extract_packages(archives, sources, packages, pins):
    inputs = []
    for name, version in packages.items():
        key = f"{name}-{version}"
        path = archives / f"{key}.crate"
        if digest(path) != pins[key]["sha256"]:
            raise ValueError(f"{path}: archive checksum mismatch")
        if (sources / key).exists():
            raise ValueError(f"{key}: source directory already exists")
        inputs.append((key, path))
    for key, path in inputs:
        with tarfile.open(path) as archive:
            for entry in archive.getmembers():
                if not (entry.name.startswith(f"{key}/") and (entry.isfile() or entry.isdir())):
                    raise ValueError(f"{path}: unexpected archive member {entry.name}")
            archive.extractall(sources, filter="data")


def apply_patch(directory, path, backup=True):
    command = ["patch", "--batch", "--forward", "--fuzz=0", "-p1"]
    if not backup:
        command.append("--no-backup-if-mismatch")
    with path.open("r") as patch:
        subprocess.run(
            command,
            cwd=directory,
            stdin=patch,
            check=True,
        )


def insert_after(path, section, lines):
    old = path.read_text()
    marker = f"[{section}]\n"
    if old.count(marker) != 1:
        raise ValueError(f"{path}: expected exactly one [{section}] section")
    path.write_text(old.replace(marker, marker + lines))


def add_paths(workspace, packages):
    lines = "".join(
        f'{name} = {{ path = "../servo-src/{name}-{version}" }}\n'
        for name, version in packages.items()
    )
    insert_after(workspace / "Cargo.toml", "patch.crates-io", lines)


def freeze_desktop_broker_edges(workspace):
    # The historical Servo proof predates the Desktop XPC client. Keep its
    # workspace manifest and lock reproducible as the application evolves.
    desktop = workspace / "crates/cate-desktop/Cargo.toml"
    ime_example = (
        '[[example]]\n'
        'name = "terminal-ime-probe"\n'
        'path = "tests/e2e/terminal_ime_probe_main.rs"\n'
        'required-features = ["e2e", "native-ui"]\n\n'
    )
    ime_dependency = (
        '[target.\'cfg(target_os = "macos")\'.dev-dependencies]\n'
        'objc2-foundation = { workspace = true, features = ["NSRange", "NSString"] }\n\n'
    )
    edges = ("gpui-apple", "objc2-core-foundation", "objc2-core-video")
    for path in (workspace / "Cargo.toml", desktop):
        manifest = path.read_text()
        if path == desktop:
            manifest = manifest.replace(ime_example, "").replace(ime_dependency, "")
        lines = manifest.splitlines(keepends=True)
        lines = [line for line in lines if not line.startswith("objc2-foundation = ")]
        for edge in edges:
            lines = [line for line in lines if not line.startswith(f"{edge} = ")]
            lines = [line.replace(f', "dep:{edge}"', "") for line in lines]
        manifest = "".join(lines).replace(
            '# The Desktop macOS browser broker ABI is the sole module-level exception.\nunsafe_code = "deny"\n',
            'unsafe_code = "forbid"\n',
        )
        path.write_text(manifest)
    (workspace / "crates/cate-desktop/build.rs").unlink(missing_ok=True)


def prepare(out, archives, pins):
    workspace = out / "workspace"
    sources = out / "servo-src"
    if workspace.exists() or sources.exists():
        raise ValueError("probe workspace or sources already exist")
    sources.mkdir()
    extract_packages(archives, sources, BASELINE_PACKAGES, pins)
    workspace.mkdir()
    for directory in (".cargo", "crates", "third_party", "xtask"):
        shutil.copytree(ROOT / directory, workspace / directory, symlinks=True)
    for name in ("Cargo.toml", "deny.toml", "rust-toolchain.toml"):
        shutil.copyfile(ROOT / name, workspace / name)
    freeze_desktop_broker_edges(workspace)
    shutil.copyfile(BASELINE_LOCK, workspace / "Cargo.lock")
    insert_after(
        workspace / "crates/cate-browser/Cargo.toml",
        "dependencies",
        'servo = { version = "=0.8.0", default-features = false, features = ["baked-in-resources"] }\n',
    )
    for name in ("compatibility-freetype.patch", "compatibility-icu21-resolver-control.patch"):
        apply_patch(workspace, REPORTS / name)
    for name in ("compatibility-candidate.patch", "compatibility-svg-alignment.patch"):
        apply_patch(sources, REPORTS / name)
    for name in ("vello-cpu-0.4.patch", "vello-cpu-0.4-canvas.patch"):
        apply_patch(sources, FIXTURE / name)
    add_paths(workspace, BASELINE_PACKAGES)


def align(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    if not (sources.is_dir() and (workspace / "Cargo.lock").is_file()):
        raise ValueError("prepare the baseline first")
    extract_packages(archives, sources, ALIGNMENT_PACKAGES, pins)
    for name in PATCHES:
        apply_patch(sources, FIXTURE / name)
    add_paths(workspace, ALIGNMENT_PACKAGES)


def align_digests(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    webdriver_manifest = sources / "webdriver-0.54.0/Cargo.toml"
    if not webdriver_manifest.is_file() or not (workspace / "Cargo.lock").is_file():
        raise ValueError("align the composed candidate before aligning the digest dependencies")
    extract_packages(archives, sources, DIGEST_PACKAGES, pins)
    apply_patch(sources, FIXTURE / "headers-csp-digests.patch")
    add_paths(workspace, DIGEST_PACKAGES)


def align_coretext(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    if any(
        not (sources / f"{name}-{version}" / "Cargo.toml").is_file()
        for name, version in DIGEST_PACKAGES.items()
    ):
        raise ValueError("align the digest dependencies before aligning CoreText")
    extract_packages(archives, sources, CORETEXT_PACKAGES, pins)
    key, = pins
    source = sources / key
    vcs = json.loads((source / ".cargo_vcs_info.json").read_text())
    if vcs["git"]["sha1"] != pins[key]["revision"] or vcs["path_in_vcs"] != "wr_glyph_rasterizer":
        raise ValueError("unexpected WebRender archive provenance")
    evidence = json.loads(CORETEXT_EVIDENCE.read_text())
    manifest = source / "Cargo.toml"
    if digest(manifest) != evidence["published"]["manifest_sha256"]:
        raise ValueError("published manifest differs from the native glyph control")
    apply_patch(sources, FIXTURE / "webrender-coretext.patch")
    if digest(manifest) != evidence["aligned"]["manifest_sha256"]:
        raise ValueError("aligned manifest differs from the native glyph control")
    add_paths(workspace, CORETEXT_PACKAGES)


def align_fontconfig(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    retained = REPORTS / "compatibility-coretext-composed-candidate.Cargo.lock"
    if digest(workspace / "Cargo.lock") != digest(retained):
        raise ValueError("resolve the retained CoreText-aligned lock before aligning Fontconfig")
    extract_packages(archives, sources, FONTCONFIG_PACKAGES, pins)
    apply_patch(sources, FIXTURE / "fontconfig-roxmltree.patch")
    add_paths(workspace, FONTCONFIG_PACKAGES)


def align_bindgen(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    if digest(workspace / "Cargo.lock") != digest(FONTCONFIG_LOCK):
        raise ValueError("resolve the retained Fontconfig-aligned lock before aligning Bindgen")
    extract_packages(archives, sources, BINDGEN_PACKAGES, pins)
    version = BINDGEN_PACKAGES["bindgen"]
    vcs = json.loads((sources / f"bindgen-{version}/.cargo_vcs_info.json").read_text())
    if vcs["git"]["sha1"] != BINDGEN_REVISION or vcs["path_in_vcs"] != "bindgen":
        raise ValueError("unexpected Bindgen archive provenance")
    apply_patch(sources, FIXTURE / "bindgen-dependencies.patch")
    add_paths(workspace, BINDGEN_PACKAGES)


def align_cexpr(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    if digest(workspace / "Cargo.lock") != digest(BINDGEN_LOCK):
        raise ValueError("resolve the retained Bindgen-aligned lock before aligning cexpr")
    extract_packages(archives, sources, CEXPR_PACKAGES, pins)
    version = CEXPR_PACKAGES["cexpr"]
    vcs = json.loads((sources / f"cexpr-{version}/.cargo_vcs_info.json").read_text())
    if vcs["git"]["sha1"] != CEXPR_REVISION:
        raise ValueError("unexpected cexpr archive provenance")
    apply_patch(sources, FIXTURE / "cexpr-nom.patch")
    add_paths(workspace, CEXPR_PACKAGES)


def align_darling(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    if digest(workspace / "Cargo.lock") != digest(CEXPR_LOCK):
        raise ValueError("resolve the retained cexpr-aligned lock before aligning Darling")
    extract_packages(archives, sources, DARLING_PACKAGES, pins)
    for name, path in (("stylo_derive", "style_derive"), ("to_shmem_derive", "to_shmem_derive")):
        source = sources / f"{name}-{DARLING_PACKAGES[name]}"
        vcs = json.loads((source / ".cargo_vcs_info.json").read_text())
        if vcs["git"]["sha1"] != STYLO_REVISION or vcs["path_in_vcs"] != path:
            raise ValueError(f"unexpected {name} archive provenance")
    apply_patch(sources, FIXTURE / "darling-syn3.patch")
    add_paths(workspace, DARLING_PACKAGES)


def align_stylo_rand(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    if digest(workspace / "Cargo.lock") != digest(DARLING_LOCK):
        raise ValueError("resolve the retained Darling-aligned lock before aligning Stylo Rand")
    extract_packages(archives, sources, STYLO_RAND_PACKAGES, pins)
    version = STYLO_RAND_PACKAGES["stylo"]
    vcs = json.loads((sources / f"stylo-{version}/.cargo_vcs_info.json").read_text())
    if vcs["git"]["sha1"] != STYLO_REVISION or vcs["path_in_vcs"] != "style":
        raise ValueError("unexpected Stylo archive provenance")
    apply_patch(sources, FIXTURE / "stylo-rand.patch")
    add_paths(workspace, STYLO_RAND_PACKAGES)


def align_itertools(out, archives, pins):
    sources = out / "servo-src"
    workspace = out / "workspace"
    if digest(workspace / "Cargo.lock") != digest(STYLO_RAND_LOCK):
        raise ValueError("resolve the retained Stylo Rand-aligned lock before aligning Itertools")
    extract_packages(archives, sources, ITERTOOLS_PACKAGES, pins)
    for name, version in ITERTOOLS_PACKAGES.items():
        source = sources / f"{name}-{version}"
        vcs = json.loads((source / ".cargo_vcs_info.json").read_text())
        if vcs["git"]["sha1"] != SERVO_REVISION or vcs["path_in_vcs"] != f"components/{name.removeprefix('servo-')}":
            raise ValueError(f"unexpected {name} archive provenance")
    apply_patch(sources, FIXTURE / "itertools-0.14.patch")
    add_paths(workspace, ITERTOOLS_PACKAGES)


def align_gpui_html(out, archives, pins):
    workspace = out / "workspace"
    retained = ITERTOOLS_LOCK.read_bytes()
    registry_macos = (
        b'[[package]]\nname = "gpui-pre-macos"\nversion = "0.3.12"\n'
        b'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
        b'checksum = "2de7d3f4ad51ac387e822495db363fcc1188d349793365731d054444c4cb06ee"\n'
    )
    # The current workspace carries the verified macOS file-drop source patch.
    current = retained.replace(registry_macos, registry_macos.split(b"source =", 1)[0], 1)
    if (workspace / "Cargo.lock").read_bytes() not in (retained, current):
        raise ValueError("resolve the retained Itertools-aligned lock before aligning GPUI HTML")
    for key, pin in pins.items():
        path = archives / f"{key}.crate"
        if digest(path) != pin["sha256"]:
            raise ValueError(f"{path}: archive checksum mismatch")
    apply_patch(workspace, FIXTURE / "gpui-html-parser.patch")


def prepare_gpui_html_smoke(out, name):
    workspace = out / "workspace"
    root_manifest = tomllib.loads((workspace / "Cargo.toml").read_text())
    smoke = out / name
    smoke.mkdir()
    shutil.copyfile(FIXTURE / "gpui-html-smoke.rs", smoke / "main.rs")
    shutil.copyfile(workspace / "Cargo.lock", smoke / "Cargo.lock")
    patch_lines = []
    for package, override in root_manifest["patch"]["crates-io"].items():
        path = (workspace / override["path"]).resolve(strict=True)
        if out not in path.parents:
            raise ValueError(f"{package}: smoke fixture override leaves its private tree")
        if package == "gpui-base":
            copy = smoke / path.name
            shutil.copytree(path, copy, symlinks=True)
            path = copy
        patch_lines.append(f'{package} = {{ path = {json.dumps(str(path))} }}\n')
    (smoke / "Cargo.toml").write_text(
        """[workspace]
resolver = "3"

[package]
name = "cate-gpui-html-smoke"
version = "0.0.0"
edition = "2024"
publish = false

[[bin]]
name = "cate-gpui-html-smoke"
path = "main.rs"

[dependencies]
gpui = { package = "gpui-pre", version = "=0.3.12" }
gpui-platform = { package = "gpui-pre-platform", version = "=0.3.12", features = ["font-kit", "runtime_shaders"] }
gpui-base = "=0.10.0"

[patch.crates-io]
"""
        + "".join(patch_lines)
    )


def synstructure_archive_pins():
    evidence = json.loads((REPORTS / "compatibility-gpui-html-summary.json").read_text())
    if digest(GPUI_HTML_LOCK) != evidence["candidate_lock_sha256"]:
        raise ValueError("HTML-aligned lock checksum differs from its audit")
    packages = tomllib.loads(GPUI_HTML_LOCK.read_text())["package"]
    owners = {
        package["name"]: package["version"] for package in packages
        if "synstructure 0.13.2" in package.get("dependencies", ())
    }
    if owners != SYNSTRUCTURE_OWNERS:
        raise ValueError("expected exactly five Synstructure 0.13.2 owners in the HTML-aligned lock")
    pins = {}
    for package in packages:
        name, version = package["name"], package["version"]
        if SYNSTRUCTURE_SMOKE_PACKAGES.get(name) == version:
            key = f"{name}-{version}"
            pins[key] = {
                "url": f"https://static.crates.io/crates/{name}/{key}.crate",
                "sha256": package["checksum"],
            }
    return pins


def align_synstructure(out, archives, pins):
    workspace, sources = out / "workspace", out / "servo-src"
    if (workspace / "Cargo.lock").read_bytes() != GPUI_HTML_LOCK.read_bytes():
        raise ValueError("resolve the retained HTML-aligned lock before aligning Synstructure")
    extract_packages(archives, sources, SYNSTRUCTURE_OWNERS, pins)
    apply_patch(sources, FIXTURE / "synstructure-0.14.patch")
    add_paths(workspace, SYNSTRUCTURE_OWNERS)


def prepare_synstructure_smokes(out, archives, pins):
    for phase in ("control", "aligned"):
        smoke = out / f"synstructure-{phase}"
        smoke.mkdir()
        sources = smoke / "sources"
        sources.mkdir()
        extract_packages(archives, sources, SYNSTRUCTURE_SMOKE_PACKAGES, pins)
        if phase == "aligned":
            apply_patch(sources, FIXTURE / "synstructure-0.14.patch")
        shutil.copyfile(FIXTURE / "synstructure-smoke.rs", smoke / "lib.rs")
        shutil.copyfile(GPUI_HTML_LOCK, smoke / "Cargo.lock")
        dependencies = "".join(
            f'{name} = {{ path = "sources/{name}-{version}" }}\n'
            for name, version in SYNSTRUCTURE_SMOKE_PACKAGES.items()
            if name != "peek-poke-derive"
        )
        (smoke / "Cargo.toml").write_text(
            """[workspace]
resolver = "3"

[package]
name = "cate-synstructure-smoke"
version = "0.0.0"
edition = "2021"
publish = false

[lib]
path = "lib.rs"

[dependencies]
"""
            + dependencies
            + '\n[patch.crates-io]\npeek-poke-derive = { path = "sources/peek-poke-derive-0.3.0" }\n'
        )


def synstructure_replay_steps():
    return (
        (prepare, archive_pins, None),
        (align, archive_pins, None),
        (align_digests, digest_archive_pins, None),
        (align_coretext, coretext_archive_pins, None),
        (align_fontconfig, fontconfig_archive_pins,
         REPORTS / "compatibility-coretext-composed-candidate.Cargo.lock"),
        (align_bindgen, bindgen_archive_pins, FONTCONFIG_LOCK),
        (align_cexpr, cexpr_archive_pins, BINDGEN_LOCK),
        (align_darling, darling_archive_pins, CEXPR_LOCK),
        (align_stylo_rand, stylo_rand_archive_pins, DARLING_LOCK),
        (align_itertools, itertools_archive_pins, STYLO_RAND_LOCK),
        (align_gpui_html, gpui_html_archive_pins, ITERTOOLS_LOCK),
        (align_synstructure, synstructure_archive_pins, GPUI_HTML_LOCK),
    )


def synstructure_replay_pins():
    combined = {}
    for _, get_pins, _ in synstructure_replay_steps():
        for key, pin in get_pins().items():
            if combined.setdefault(key, pin)["sha256"] != pin["sha256"]:
                raise ValueError(f"{key}: conflicting archive checksums across replay steps")
    return combined


def replay_synstructure(out, archives, pins):
    for key, pin in pins.items():
        archive = archives / f"{key}.crate"
        if not archive.is_file() or archive.is_symlink() or digest(archive) != pin["sha256"]:
            raise ValueError(f"{key}: missing or changed replay archive")
    for apply, get_pins, seed in synstructure_replay_steps():
        if seed is not None:
            shutil.copyfile(seed, out / "workspace/Cargo.lock")
        apply(out, archives, get_pins())


def syn_owner_archive_pins():
    evidence = json.loads((REPORTS / "compatibility-synstructure-summary.json").read_text())
    if digest(SYNSTRUCTURE_LOCK) != evidence["lock_sha256"]:
        raise ValueError("the retained Synstructure lock differs from its audit")
    packages = {(package["name"], package["version"]): package
                for package in tomllib.loads(SYNSTRUCTURE_LOCK.read_text())["package"]}
    owners = list(SERVO_SYN_OWNERS.items())
    owners.extend((name, version) for name, versions in WINDOWS_SYN_OWNERS.items() for version in versions)
    pins = {}
    for name, version in owners:
        package = packages[name, version]
        if "syn 2.0.119" not in package.get("dependencies", ()):
            raise ValueError(f"{name} {version}: expected the audited Syn 2 dependency")
        key = f"{name}-{version}"
        pins[key] = {
            "url": f"https://static.crates.io/crates/{name}/{key}.crate",
            "sha256": package["checksum"],
        }
    pins[PRETTYPLEASE_SYN3] = {
        "url": f"https://static.crates.io/crates/prettyplease/{PRETTYPLEASE_SYN3}.crate",
        "sha256": PRETTYPLEASE_SYN3_SHA256,
    }
    return pins


def align_syn_owners(out, archives, pins):
    workspace, sources = out / "workspace", out / "servo-src"
    if (workspace / "Cargo.lock").read_bytes() != SYNSTRUCTURE_LOCK.read_bytes():
        raise ValueError("resolve the retained Synstructure-aligned lock first")
    for key, pin in pins.items():
        archive = archives / f"{key}.crate"
        if not archive.is_file() or archive.is_symlink() or digest(archive) != pin["sha256"]:
            raise ValueError(f"{key}: missing or changed Syn owner archive")
    extract_packages(archives, sources, SERVO_SYN_OWNERS, pins)
    windows_paths = []
    for name, versions in WINDOWS_SYN_OWNERS.items():
        for version in versions:
            extract_packages(archives, sources, {name: version}, pins)
            alias = f"{name}-{version.replace('.', '-')}"
            windows_paths.append(f'{alias} = {{ package = "{name}", path = "../servo-src/{name}-{version}" }}\n')
    for patch in ("servo-macros-syn3.patch", "bindgen-syn3.patch", "windows-macros-syn3.patch"):
        apply_patch(sources, FIXTURE / patch)
    add_paths(workspace, SERVO_SYN_OWNERS)
    insert_after(workspace / "Cargo.toml", "patch.crates-io", "".join(windows_paths))


def remaining_syn_archive_pins():
    evidence = json.loads((REPORTS / "compatibility-syn-owners-summary.json").read_text())
    if digest(SYN_OWNERS_LOCK) != evidence["candidate_lock_sha256"]:
        raise ValueError("the Syn owners lock differs from its audit")
    records = tomllib.loads(SYN_OWNERS_LOCK.read_text())["package"]
    owners = [row for row in records if "syn 2.0.119" in row.get("dependencies", [])]
    if sorted(f"{row['name']} {row['version']}" for row in owners) != evidence["remaining_syn_2_owners"]:
        raise ValueError("the remaining Syn 2 owners differ from the audit")
    return {
        f"{row['name']}-{row['version']}": {
            "url": f"https://static.crates.io/crates/{row['name']}/{row['name']}-{row['version']}.crate",
            "sha256": row["checksum"], "name": row["name"], "version": row["version"],
        }
        for row in owners
    }


def align_remaining_syn(out, archives, pins):
    workspace, sources = out / "workspace", out / "servo-src"
    if (workspace / "Cargo.lock").read_bytes() != SYN_OWNERS_LOCK.read_bytes():
        raise ValueError("resolve the retained Syn owners lock before alignment")
    owners = {pin["name"]: pin["version"] for pin in pins.values()}
    if len(owners) != len(pins):
        raise ValueError("duplicated remaining Syn owner package names")
    extract_packages(archives, sources, owners, pins)
    for patch in ("diplomat-jni-syn3.patch", "independent-derives-syn3.patch"):
        apply_patch(sources, FIXTURE / patch)
    add_paths(workspace, owners)


def attach_frame_probe(out):
    workspace = out / "workspace"
    evidence = json.loads((REPORTS / "compatibility-syn-final-summary.json").read_text())
    if digest(FINAL_SYN_LOCK) != evidence["lock_sha256"]:
        raise ValueError("the frozen final Servo lock differs from its audit")
    frozen = FINAL_SYN_LOCK.read_text()
    packages = tomllib.loads(frozen)["package"]
    browser, = [package for package in packages if package["name"] == "cate-browser"]
    owner = f'name = "cate-browser"\nversion = "{browser["version"]}"\ndependencies = [\n'
    locked = owner + "".join(f' "{name}",\n' for name in browser["dependencies"])
    pinned = {"dpi": "0.1.2", "rustls": "0.23.46"}
    for name, version in pinned.items():
        versions = [package["version"] for package in packages if package["name"] == name]
        if versions != [version] or name in browser["dependencies"]:
            raise ValueError(f"{name}: unexpected edge or version in the frozen lock")
    staged = owner + "".join(
        f' "{name}",\n' for name in sorted([*browser["dependencies"], *pinned])
    )
    if frozen.count(locked) != 1:
        raise ValueError("the frozen lock has an unexpected cate-browser entry")
    expected_lock = frozen.replace(locked, staged, 1)
    lock = workspace / "Cargo.lock"
    if lock.read_text() not in (frozen, expected_lock):
        raise ValueError("resolve the frozen final Servo lock before attaching the frame probe")

    manifest = workspace / "crates/cate-browser/Cargo.toml"
    parsed = tomllib.loads(manifest.read_text())
    if parsed["dependencies"].get("servo") != {
        "version": "=0.8.0", "default-features": False, "features": ["baked-in-resources"],
    }:
        raise ValueError("the browser manifest has an unexpected Servo dependency")
    feature = {"servo-frame-probe": ["dep:dpi", "dep:rustls"]}
    dependencies = {
        "dpi": {"version": "=0.1.2", "optional": True},
        "rustls": {
            "version": "=0.23.46",
            "default-features": False,
            "features": ["aws_lc_rs", "std"],
            "optional": True,
        },
    }
    if parsed.get("features") == feature:
        if any(parsed["dependencies"].get(name) != value for name, value in dependencies.items()):
            raise ValueError("the staged browser manifest has unexpected frame probe dependencies")
    else:
        if "features" in parsed or pinned.keys() & parsed["dependencies"].keys():
            raise ValueError("the browser manifest has conflicting frame probe settings")
        insert_after(
            manifest,
            "dependencies",
            'dpi = { version = "=0.1.2", optional = true }\n'
            'rustls = { version = "=0.23.46", default-features = false, features = ["aws_lc_rs", "std"], optional = true }\n',
        )
        with manifest.open("a") as output:
            output.write('\n[features]\nservo-frame-probe = ["dep:dpi", "dep:rustls"]\n')

    for relative in (
        "crates/cate-browser/src/main.rs",
        "crates/cate-browser/src/servo/page_dial.rs",
        "crates/cate-browser/src/servo/page_slots.rs",
        "crates/cate-browser/src/servo/pdf_interaction.rs",
        "crates/cate-browser/src/servo/pdf_route.rs",
        "crates/cate-browser/src/servo/probe.rs",
        "fixtures/servo-svg-alignment/offscreen-loopback.rs",
        "fixtures/servo-svg-alignment/favicon-page.rs",
        "fixtures/servo-svg-alignment/pdf-interaction.rs",
        "fixtures/servo-svg-alignment/loopback-page.rs",
        "fixtures/servo-svg-alignment/pdf-origin-probe.rs",
        "fixtures/servo-svg-alignment/pdf-viewer-probe.rs",
    ):
        destination = workspace / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / relative, destination)
    lock.write_text(expected_lock)
    print(f"{digest(lock)}  {lock}")


def attach_native_surface(out, archives):
    attach_frame_probe(out)
    workspace, sources = out / "workspace", out / "servo-src"
    name, version = "servo-paint-api", "0.8.0"
    lock = workspace / "Cargo.lock"
    frozen = lock.read_text()
    packages = tomllib.loads(frozen)["package"]
    paint, = [package for package in packages if package["name"] == name]
    mach, = [package for package in packages if package["name"] == "mach2"]
    if paint["version"] != version or mach["version"] != "0.6.0" or "mach2" in paint["dependencies"]:
        raise ValueError("unexpected packages in the frozen Servo surface graph")
    extract_packages(archives, sources, {name: version},
                     {f"{name}-{version}": {"sha256": paint["checksum"]}})
    apply_patch(sources, FIXTURE / "macos-iosurface-publish.patch")
    add_paths(workspace, {name: version})
    with (workspace / "crates/cate-browser/Cargo.toml").open("a") as manifest:
        manifest.write('servo-native-surface = ["servo-frame-probe"]\n')

    package = f'name = "{name}"\nversion = "{version}"\n'
    registry = f'source = "{paint["source"]}"\nchecksum = "{paint["checksum"]}"\n'
    deps = paint["dependencies"]
    declared = 'dependencies = [\n' + "".join(f' "{item}",\n' for item in deps) + ']\n'
    native = 'dependencies = [\n' + "".join(f' "{item}",\n' for item in sorted([*deps, 'mach2'])) + ']\n'
    record = package + registry + declared
    if frozen.count(record) != 1:
        raise ValueError("unexpected Servo paint lock record")
    lock.write_text(frozen.replace(record, package + native, 1))
    print(f"{digest(lock)}  {lock}")


def attach_routed_surface(out, archives):
    attach_native_surface(out, archives)
    workspace, sources = out / "workspace", out / "servo-src"
    lock = workspace / "Cargo.lock"
    frozen = lock.read_text()
    packages = tomllib.loads(frozen)["package"]
    locked, = (package for package in packages if package["name"] == "servo")
    if locked["version"] != "0.8.0" or locked["source"] != "registry+https://github.com/rust-lang/crates.io-index":
        raise ValueError("unexpected registry identity for servo")
    extract_packages(archives, sources, {"servo": "0.8.0"},
                     {"servo-0.8.0": {"sha256": locked["checksum"]}})
    label = 'name = "servo"\nversion = "0.8.0"\n'
    provenance = f'source = "{locked["source"]}"\nchecksum = "{locked["checksum"]}"\n'
    if frozen.count(label + provenance) != 1:
        raise ValueError("unexpected lock provenance for servo")
    frozen = frozen.replace(label + provenance, label, 1)
    patch = FIXTURE / "workspace-network-dialer.patch"
    if digest(patch) != "ab5eae79cdfca4e89ae4bbc47e082640c82957129168907955cf45d161846dd1":
        raise ValueError("the workspace network dialer patch differs from its pin")
    apply_patch(sources, patch)
    add_paths(workspace, {"servo": "0.8.0"})
    with (workspace / "crates/cate-browser/Cargo.toml").open("a") as manifest:
        manifest.write('servo-page-routing = ["servo-native-surface"]\n')
    lock.write_text(frozen)
    print(f"{digest(lock)}  {lock}")


def attach_main_resource_outcome(out, archives):
    workspace, sources = out / "workspace", out / "servo-src"
    lock = workspace / "Cargo.lock"
    if digest(lock) != "db204e823997761655d0257a62990405a19d4db0fdbedbfc9a91d3dcef6aa22e":
        raise ValueError("reconstruct the pinned routed candidate first")
    patch = FIXTURE / "main-resource-outcome.patch"
    if digest(patch) != "2485036b249a1df18582d77c65f89378c4562f96f894cf395d38f999cbec2d95":
        raise ValueError("the main resource outcome patch differs from its pin")
    probe_patch = FIXTURE / "main-resource-outcome-probe.patch"
    if digest(probe_patch) != "30fb4da691d18676b21fe1d7f3763e4638a200568c0f6dd7a55fd1f6006b918a":
        raise ValueError("the main resource probe patch differs from its pin")

    frozen = lock.read_text()
    packages = tomllib.loads(frozen)["package"]
    overrides = {"servo-constellation": "0.8.0", "servo-constellation-traits": "0.8.0"}
    pins = {}
    for name, version in overrides.items():
        locked, = (package for package in packages if package["name"] == name)
        if locked["version"] != version or locked["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError(f"unexpected registry identity for {name}")
        label = f'name = "{name}"\nversion = "{version}"\n'
        provenance = f'source = "{locked["source"]}"\nchecksum = "{locked["checksum"]}"\n'
        if frozen.count(label + provenance) != 1:
            raise ValueError(f"unexpected lock provenance for {name}")
        frozen = frozen.replace(label + provenance, label, 1)
        pins[f"{name}-{version}"] = {"sha256": locked["checksum"]}

    manifest = workspace / "crates/cate-browser/Cargo.toml"
    features = tomllib.loads(manifest.read_text())["features"]
    if features.get("servo-page-routing") != ["servo-native-surface"]:
        raise ValueError("the main resource fixture requires the routed renderer")
    extract_packages(archives, sources, overrides, pins)
    apply_patch(sources, patch, backup=False)
    apply_patch(workspace, probe_patch, backup=False)
    add_paths(workspace, overrides)
    with manifest.open("a") as output:
        output.write('servo-main-resource-outcome = ["servo-page-routing"]\n')
    lock.write_text(frozen)
    print(f"{digest(lock)}  {lock}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    phases = {
        "prepare": (prepare, archive_pins),
        "align": (align, archive_pins),
        "align-digests": (align_digests, digest_archive_pins),
        "align-coretext": (align_coretext, coretext_archive_pins),
        "align-fontconfig": (align_fontconfig, fontconfig_archive_pins),
        "align-bindgen": (align_bindgen, bindgen_archive_pins),
        "align-cexpr": (align_cexpr, cexpr_archive_pins),
        "align-darling": (align_darling, darling_archive_pins),
        "align-stylo-rand": (align_stylo_rand, stylo_rand_archive_pins),
        "align-itertools": (align_itertools, itertools_archive_pins),
        "align-gpui-html": (align_gpui_html, gpui_html_archive_pins),
        "align-synstructure": (align_synstructure, synstructure_archive_pins),
        "replay-synstructure": (replay_synstructure, synstructure_replay_pins),
        "align-syn-owners": (align_syn_owners, syn_owner_archive_pins),
        "align-remaining-syn": (align_remaining_syn, remaining_syn_archive_pins),
        "prepare-synstructure-smokes": (prepare_synstructure_smokes, synstructure_archive_pins),
    }
    pin_phases = {
        "pins": archive_pins,
        "digest-pins": digest_archive_pins,
        "coretext-pins": coretext_archive_pins,
        "fontconfig-pins": fontconfig_archive_pins,
        "bindgen-pins": bindgen_archive_pins,
        "cexpr-pins": cexpr_archive_pins,
        "darling-pins": darling_archive_pins,
        "stylo-rand-pins": stylo_rand_archive_pins,
        "itertools-pins": itertools_archive_pins,
        "gpui-html-pins": gpui_html_archive_pins,
        "synstructure-pins": synstructure_archive_pins,
        "synstructure-replay-pins": synstructure_replay_pins,
        "syn-owner-pins": syn_owner_archive_pins,
        "remaining-syn-pins": remaining_syn_archive_pins,
    }
    smoke_phases = {
        "prepare-gpui-html-control": "gpui-html-control",
        "prepare-gpui-html-smoke": "gpui-html-smoke",
    }
    parser.add_argument("phase", choices=(*phases, *pin_phases, *smoke_phases, "attach-frame-probe",
                                          "attach-native-surface", "attach-routed-surface",
                                          "attach-main-resource-outcome"))
    parser.add_argument("--out", type=Path, help="existing private directory under target/")
    parser.add_argument("--archives", type=Path, help="directory containing the pinned .crate archives")
    args = parser.parse_args()
    if args.phase in pin_phases:
        print(json.dumps(pin_phases[args.phase](), indent=2, sort_keys=True))
        return
    if args.out is None:
        parser.error("preparation and alignment require --out")
    out = args.out.resolve(strict=True)
    if (ROOT / "target").resolve() not in out.parents:
        parser.error("--out must be a private directory under target/")
    if args.phase == "attach-frame-probe":
        attach_frame_probe(out)
        return
    if args.phase in smoke_phases:
        prepare_gpui_html_smoke(out, smoke_phases[args.phase])
        return
    if args.archives is None:
        parser.error("composition requires --archives")
    if args.phase == "attach-native-surface":
        attach_native_surface(out, args.archives)
        return
    if args.phase == "attach-routed-surface":
        attach_routed_surface(out, args.archives)
        return
    if args.phase == "attach-main-resource-outcome":
        attach_main_resource_outcome(out, args.archives)
        return
    apply, pins = phases[args.phase]
    apply(out, args.archives, pins())


if __name__ == "__main__":
    main()
