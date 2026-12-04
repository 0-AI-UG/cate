#![cfg(unix)]

use cate_desktop::{DeviceEnginePins, EngineArchiveAssets, EngineReleaseSource};
use cate_foundation::{
    ENGINE_ARCHIVE_FILE, EngineArchiveCache, EngineArchiveManifest, EngineReleaseManifest,
    SigningKey, StagedEngineArchive, engine_archive_header, engine_archive_signing_message,
    engine_release_signing_message, prepare_private_directory, sha256_hex,
};
use cate_protocol::{BuildInfo, CLI_ARTIFACT, ENGINE_ARTIFACT, VersionInfo};
use cate_test_support::TestRun;
use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use std::{
    fs,
    net::Ipv4Addr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
    time::{Instant, timeout},
};

const BUILD: &str = "signed-install-contract";
const OTHER: &str = "unpublished-install-contract";

fn native_probe(root: &Path, version: &VersionInfo) -> Vec<u8> {
    let source = root.join("version-probe.c");
    let program = root.join("version-probe");
    let output = |artifact| {
        let mut metadata = serde_json::to_value(version).unwrap();
        metadata["artifact"] = json!(artifact);
        serde_json::to_string(&metadata.to_string()).unwrap()
    };
    fs::write(
        &source,
        format!(
            r#"#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {{
    if (argc != 3 || strcmp(argv[1], "version") || strcmp(argv[2], "--json")) return 2;
    const char *name = strrchr(argv[0], '/');
    if (!name) return 3;
    if (!strcmp(name, "/cate-engine")) return puts({}) < 0;
    if (!strcmp(name, "/cate")) return puts({}) < 0;
    return 4;
}}
"#,
            output(ENGINE_ARTIFACT),
            output(CLI_ARTIFACT)
        ),
    )
    .unwrap();
    let result = Command::new("/usr/bin/cc")
        .arg(&source)
        .arg("-o")
        .arg(&program)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::read(program).unwrap()
}

fn package(root: &Path, signer: &SigningKey, version: &VersionInfo, include_cli: bool) -> Vec<u8> {
    let build = version.build.as_ref().unwrap();
    let runtime = native_probe(root, version);
    let skill = b"# Signed archive fixture skill";
    let license = b"MIT archive fixture";
    let source = root.join("catalog/assets");
    fs::create_dir_all(source.join("skills/demo")).unwrap();
    fs::create_dir_all(source.join("licenses")).unwrap();
    fs::write(source.join("skills/demo/SKILL.md"), skill).unwrap();
    fs::write(source.join("licenses/demo.txt"), license).unwrap();
    fs::write(
        source.join("manifest.json"),
        serde_json::to_vec(&json!({
            "schema": 2, "pending": [],
            "assets": [{
                "path": "assets/skills/demo/SKILL.md", "sha256": sha256_hex(skill),
                "source": "https://fixture.invalid/skill", "license": "MIT",
                "license_file": "assets/licenses/demo.txt", "license_sha256": sha256_hex(license)
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let release = serde_json::to_vec(&EngineReleaseManifest {
        format: 1,
        build: BUILD.into(),
        version: version.product.clone(),
        compatibility: version.compatibility,
        target: build.target.clone(),
        binary_size: runtime.len() as u64,
        binary_sha256: sha256_hex(&runtime),
    })
    .unwrap();
    let signature = signer
        .sign(&engine_release_signing_message(&release).unwrap())
        .unwrap();
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, mode, bytes) in [
        ("cate-engine", 0o755, runtime.as_slice()),
        ("cate", 0o755, runtime.as_slice()),
        ("BUILD", 0o644, format!("{BUILD}\n").as_bytes()),
        ("manifest.json", 0o644, &release),
        ("manifest.sig", 0o644, &signature),
        ("licenses/demo.txt", 0o644, license.as_slice()),
        ("skills/demo/SKILL.md", 0o644, skill.as_slice()),
    ] {
        if name == "cate" && !include_cli {
            continue;
        }
        let header = engine_archive_header(name, bytes.len() as u64, mode).unwrap();
        tar.append(&header, bytes).unwrap();
    }
    let archive = tar.into_inner().unwrap().finish().unwrap();
    let manifest = serde_json::to_vec(&EngineArchiveManifest {
        format: 1,
        artifact: "cate-engine-archive".into(),
        build: BUILD.into(),
        target: build.target.clone(),
        version: version.product.clone(),
        compatibility: version.compatibility,
        archive_size: archive.len() as u64,
        archive_sha256: sha256_hex(&archive),
    })
    .unwrap();
    let signature = signer
        .sign(&engine_archive_signing_message(&manifest).unwrap())
        .unwrap();
    let assets = root.join("assets");
    fs::create_dir(&assets).unwrap();
    fs::write(assets.join("archive.json"), manifest).unwrap();
    fs::write(assets.join("archive.sig"), signature).unwrap();
    fs::write(assets.join(ENGINE_ARCHIVE_FILE), &archive).unwrap();
    archive
}

struct Origin {
    requests: Arc<Mutex<Vec<(String, u16)>>>,
    server: JoinHandle<()>,
}

impl Origin {
    async fn start(root: &Path) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        fs::write(
            root.join("origin"),
            format!("http://{}", listener.local_addr().unwrap()),
        )
        .unwrap();
        let routes = root.join("assets");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let server = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (rx, mut tx) = stream.into_split();
                let mut rx = BufReader::new(rx);
                let mut request = String::new();
                if rx.read_line(&mut request).await.is_err() {
                    continue;
                }
                let Some(path) = request.split_ascii_whitespace().nth(1) else {
                    continue;
                };
                loop {
                    let mut line = Vec::new();
                    if rx.read_until(b'\n', &mut line).await.unwrap() == 0 || line == b"\r\n" {
                        break;
                    }
                }
                let body = match path {
                    "/archive.json" | "/archive.sig" | "/cate-engine.tar.gz" => {
                        fs::read(routes.join(&path[1..])).ok()
                    }
                    _ => None,
                };
                let (status, body) = body.map_or((404, Vec::new()), |data| (200, data));
                log.lock().unwrap().push((path.into(), status));
                let header = format!(
                    "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if tx.write_all(header.as_bytes()).await.is_ok() {
                    let _ = tx.write_all(&body).await;
                }
            }
        });
        Self { requests, server }
    }

    fn requests(&self) -> Vec<(String, u16)> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn local_transfer(root: &Path) -> PathBuf {
    let curl = root.join("curl-loopback-fixture");
    fs::write(
        &curl,
        r#"#!/bin/sh
set -eu
[ "$1" = --disable ] || exit 2
previous=
limit=
for arg do
    if [ "$previous" = --max-filesize ]; then limit=$arg; fi
    previous=$arg
done
case "$previous" in
    https://fixture.invalid/*) route=${previous#https://fixture.invalid} ;;
    *) exit 3 ;;
esac
base=${0%/*}
origin=$(/bin/cat "$base/origin")
case "$origin" in
    http://127.0.0.1:*) ;;
    *) exit 4 ;;
esac
exec /usr/bin/env -i HOME="$base" /usr/bin/curl --disable --noproxy '*' --proto '=http' \
    --silent --fail --max-time 10 --max-filesize "$limit" --url "$origin$route"
"#,
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    curl
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionCase {
    CachedReuse,
    InstalledOnly,
    MissingDiagnostic,
}

fn version() -> VersionInfo {
    VersionInfo {
        build: Some(Box::new(BuildInfo {
            id: Some(BUILD.into()),
            ..BuildInfo::default()
        })),
        ..VersionInfo::default()
    }
}

async fn selected_case(case: SelectionCase) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let private = fixture.root();
    let (signer, _) = SigningKey::generate().unwrap();
    let version = version();
    let target = &version.build.as_ref().unwrap().target;
    let archive = package(private, &signer, &version, true);
    let origin = Origin::start(private).await;
    let install = private.join("engines");
    let packages = private.join("packages");
    prepare_private_directory(&install).unwrap();
    let owner =
        DeviceEnginePins::initialize(private.join("device"), install.clone(), target.clone())
            .await
            .unwrap();
    let cache = EngineArchiveCache::new(packages.clone(), Some(private.join("catalog")));
    let source = EngineReleaseSource {
        curl: local_transfer(private),
        staging_directory: private.join("binary-staging"),
        public_key: *signer.public_key(),
    };
    let assets = |build: &str, archive_url: &str| EngineArchiveAssets {
        build: build.into(),
        manifest_url: "https://fixture.invalid/archive.json".into(),
        signature_url: "https://fixture.invalid/archive.sig".into(),
        archive_url: format!("https://fixture.invalid/{archive_url}"),
    };
    let request = assets(BUILD, ENGINE_ARCHIVE_FILE);
    let deadline = || Instant::now() + Duration::from_secs(10);

    if case == SelectionCase::MissingDiagnostic {
        let error = owner
            .select_archive(&source, &assets(BUILD, "missing"), &cache, deadline())
            .await
            .unwrap_err();
        assert!(origin.requests().contains(&("/missing".into(), 404)));
        assert_eq!(owner.current().await.unwrap(), None);
        assert!(fs::read_dir(&packages).unwrap().next().is_none());
        assert!(!install.join(BUILD).exists());
        assert!(error.to_string().contains("HTTP 404"), "{error}");
        return;
    }

    if case == SelectionCase::CachedReuse {
        let mismatch = owner
            .select_archive(
                &source,
                &assets(OTHER, ENGINE_ARCHIVE_FILE),
                &cache,
                deadline(),
            )
            .await
            .unwrap_err();
        assert!(
            mismatch
                .to_string()
                .contains("does not match selected build"),
            "{mismatch}"
        );
        assert!(
            !origin
                .requests()
                .iter()
                .any(|(path, _)| path.ends_with(".gz"))
        );
        assert!(!install.join(OTHER).exists());

        let compressed = private.join("assets").join(ENGINE_ARCHIVE_FILE);
        let mut tampered = archive.clone();
        tampered[0] ^= 1;
        fs::write(&compressed, tampered).unwrap();
        let bad = owner
            .select_archive(&source, &request, &cache, deadline())
            .await
            .unwrap_err();
        assert!(
            bad.to_string()
                .contains("engine archive integrity check failed"),
            "{bad}"
        );
        assert_eq!(owner.current().await.unwrap(), None);
        assert!(fs::read_dir(&packages).unwrap().next().is_none());
        assert!(!install.join(BUILD).exists());
        fs::write(compressed, archive).unwrap();
    }

    assert!(
        owner
            .select_archive(&source, &request, &cache, deadline())
            .await
            .unwrap()
    );
    assert_eq!(owner.current().await.unwrap().as_deref(), Some(BUILD));
    assert!(install.join(BUILD).join("cate-engine").is_file());
    assert!(install.join(BUILD).join("cate").is_file());
    let requests = origin.requests();
    assert!(requests.contains(&("/cate-engine.tar.gz".into(), 200)));
    fs::remove_dir_all(private.join("assets")).unwrap();
    if case == SelectionCase::InstalledOnly {
        fs::remove_dir_all(&packages).unwrap();
    }
    let outcome = owner
        .select_archive(&source, &request, &cache, deadline())
        .await;
    assert!(
        matches!(outcome, Ok(false)),
        "verified installation should remain selected without downloading again: {outcome:?}; new requests: {:?}",
        &origin.requests()[requests.len()..]
    );
    assert_eq!(origin.requests(), requests);
    assert_eq!(owner.current().await.unwrap().as_deref(), Some(BUILD));
}

#[tokio::test]
async fn signed_native_archive_selection_reuses_cache_and_rejects_bad_downloads() {
    timeout(
        Duration::from_secs(30),
        selected_case(SelectionCase::CachedReuse),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "gap: installed-engine-selection-still-needs-archive-cache"]
async fn an_existing_verified_engine_needs_no_archive_cache_or_second_download() {
    timeout(
        Duration::from_secs(30),
        selected_case(SelectionCase::InstalledOnly),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "gap: engine-download-masks-http-status"]
async fn missing_signed_archive_reports_the_origin_http_status() {
    timeout(
        Duration::from_secs(30),
        selected_case(SelectionCase::MissingDiagnostic),
    )
    .await
    .unwrap();
}

#[test]
fn signed_archive_without_a_cli_is_rejected_without_leaving_a_stage() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let (signer, _) = SigningKey::generate().unwrap();
    let version = version();
    let target = &version.build.as_ref().unwrap().target;
    package(root, &signer, &version, false);
    let scratch = root.join("scratch");
    prepare_private_directory(&scratch).unwrap();
    let error = StagedEngineArchive::open(
        &root.join("assets"),
        Some(&root.join("catalog")),
        &scratch,
        signer.public_key(),
        BUILD,
        target,
    )
    .err()
    .expect("a signed archive still requires its CLI member");
    assert!(error.to_string().ends_with("header for cate"), "{error}");
    assert!(fs::read_dir(scratch).unwrap().next().is_none());
}
