#![cfg(unix)]

use cate_foundation::fill_random;
use cate_protocol::browser_host::{
    BootstrapStatus, CLOSE_DIAGRAM, CLOSE_PDF, DIAGRAM_ORIGIN_BYTES, DiagramKind, DiagramMime,
    DiagramStatus, MAX_DIAGRAM_CHUNK_BYTES, MAX_DIAGRAM_SOURCE_BYTES, MAX_PDF_RESOURCE_CHUNK,
    NONCE_BYTES, OPEN_DIAGRAM, OPEN_PDF, PDF_ORIGIN_BYTES, PdfMime, PdfStatus, QUERY_RENDERER,
    READ_DIAGRAM_RESOURCE, READ_PDF_RESOURCE, RECORD_BYTES, RendererStatus, bootstrap_status,
    hello,
};
use std::{
    env, fs,
    io::{self, BufReader, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const DEADLINE: Duration = Duration::from_secs(5);

#[test]
fn browser_host_owns_its_profile_until_the_launcher_closes_the_control_pipe() {
    let profile = Profile::new();
    let mut owner = Host::start(&profile.0);
    assert_eq!(owner.bootstrap(1), Some(BootstrapStatus::Accepted));
    owner.write(&[QUERY_RENDERER]);
    assert_eq!(
        RendererStatus::decode(owner.read::<1>()[0]),
        Some(RendererStatus::Unavailable)
    );

    let mut contender = Host::start(&profile.0);
    assert_eq!(contender.bootstrap(2), Some(BootstrapStatus::ProfileBusy));
    assert!(!contender.wait().success());

    drop(owner.child.stdin.take());
    assert!(owner.wait().success(), "host must exit successfully on EOF");

    let mut successor = Host::start(&profile.0);
    assert_eq!(successor.bootstrap(3), Some(BootstrapStatus::Accepted));
    drop(successor.child.stdin.take());
    assert!(successor.wait().success());
}

#[test]
fn forced_host_exit_releases_only_its_own_profile() {
    let first_profile = Profile::new();
    let second_profile = Profile::new();
    let mut first = Host::start(&first_profile.0);
    assert_eq!(first.bootstrap(1), Some(BootstrapStatus::Accepted));
    let mut second = Host::start(&second_profile.0);
    assert_eq!(second.bootstrap(2), Some(BootstrapStatus::Accepted));

    first
        .child
        .kill()
        .expect("force the first browser host to exit");
    assert!(!first.wait().success());

    let mut replacement = Host::start(&first_profile.0);
    assert_eq!(replacement.bootstrap(3), Some(BootstrapStatus::Accepted));
    let mut contender = Host::start(&second_profile.0);
    assert_eq!(contender.bootstrap(4), Some(BootstrapStatus::ProfileBusy));
    assert!(!contender.wait().success());
    second.write(&[QUERY_RENDERER]);
    assert_eq!(
        RendererStatus::decode(second.read::<1>()[0]),
        Some(RendererStatus::Unavailable)
    );

    drop(replacement.child.stdin.take());
    assert!(replacement.wait().success());
    drop(second.child.stdin.take());
    assert!(second.wait().success());
}

#[test]
fn incomplete_bootstrap_and_failed_control_leave_the_profile_reacquirable() {
    let profile = Profile::new();
    let opening = hello([1; NONCE_BYTES]);
    let mut partial = Host::start(&profile.0);
    partial.write(&opening[..RECORD_BYTES - 1]);

    let mut owner = Host::start(&profile.0);
    assert_eq!(owner.bootstrap(2), Some(BootstrapStatus::Accepted));
    partial.write(&opening[RECORD_BYTES - 1..]);
    assert_eq!(
        bootstrap_status(opening, partial.read()),
        Some(BootstrapStatus::ProfileBusy)
    );
    assert!(!partial.wait().success());

    owner.write(&[0]);
    assert!(!owner.wait().success());

    let mut successor = Host::start(&profile.0);
    assert_eq!(successor.bootstrap(3), Some(BootstrapStatus::Accepted));
    successor.write(&[QUERY_RENDERER]);
    assert_eq!(
        RendererStatus::decode(successor.read::<1>()[0]),
        Some(RendererStatus::Unavailable)
    );
    drop(successor.child.stdin.take());
    assert!(successor.wait().success());
}

#[test]
fn legacy_browser_bootstrap_does_not_admit_an_unscoped_pdf_close() {
    let profile = Profile::new();
    for version in [2, 3] {
        let mut legacy = Host::start(&profile.0);
        let mut opening = hello([1; NONCE_BYTES]);
        opening[6] = version;
        legacy.write(&opening);
        drop(legacy.child.stdin.take());
        assert!(!legacy.wait().success());
    }

    let mut current = Host::start(&profile.0);
    assert_eq!(current.bootstrap(2), Some(BootstrapStatus::Accepted));
    drop(current.child.stdin.take());
    assert!(current.wait().success());
}

#[test]
fn pdf_operations_require_explicit_launch_mode() {
    let profile = Profile::new();
    let mut host = Host::start(&profile.0);
    assert_eq!(host.bootstrap(1), Some(BootstrapStatus::Accepted));
    host.write(&[OPEN_PDF]);
    assert!(!host.wait().success());
}

#[test]
fn surface_probe_requires_explicit_launch_mode() {
    use cate_protocol::browser_host::{PROBE_SURFACE, PULL_PROBE_FRAME, RELEASE_PROBE_FRAME};

    let profile = Profile::new();
    for opcode in [PROBE_SURFACE, PULL_PROBE_FRAME, RELEASE_PROBE_FRAME] {
        let mut host = Host::start(&profile.0);
        assert_eq!(host.bootstrap(1), Some(BootstrapStatus::Accepted));
        host.write(&[opcode]);
        assert!(!host.wait().success());
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "gap: browser-page-capture-opcode-missing"]
fn a_page_controls_host_answers_capture_without_retiring_its_control_stream() {
    use cate_protocol::browser_host::{CAPTURE_PAGE, ProbeFrameStatus};
    use std::net::{Ipv4Addr, TcpListener};

    let executable = env::var_os("CATE_TEST_PAGE_CAPTURE_HOST")
        .expect("inject the current-source Servo host with page controls");
    let connector = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let profile = Profile::new();
    let mut command = Command::new(executable);
    command
        .env_clear()
        .args(["--profile".as_ref(), profile.0.as_os_str()])
        .arg("--page-surfaces")
        .env(
            "CATE_PAGE_DIAL_PORT",
            connector.local_addr().unwrap().port().to_string(),
        )
        .env("CATE_PAGE_DIAL_TOKEN", "a1".repeat(32));
    let mut host = Host::spawn(command, &profile.0);
    assert_eq!(host.bootstrap(1), Some(BootstrapStatus::Accepted));
    host.write(&[QUERY_RENDERER]);
    let renderer = RendererStatus::decode(host.read::<1>()[0]).unwrap();
    assert!(
        renderer.supports_page_controls(),
        "the fixture needs a page-controls host"
    );

    let mut capture = [0; 9];
    capture[0] = CAPTURE_PAGE;
    capture[1..].copy_from_slice(&7_u64.to_be_bytes());
    host.write(&capture);
    let response = host
        .replies
        .recv_timeout(DEADLINE)
        .expect("a page-controls host must answer CAPTURE_PAGE without closing its stream")
        .unwrap();
    let status = ProbeFrameStatus::decode(response);
    assert!(matches!(
        status,
        Some(ProbeFrameStatus::Stale | ProbeFrameStatus::Unavailable)
    ));
    host.write(&[QUERY_RENDERER]);
    assert_eq!(RendererStatus::decode(host.read::<1>()[0]), Some(renderer));
    drop(host.child.stdin.take());
    assert!(host.wait().success());
}

#[test]
fn release_host_has_no_test_probe_modes() {
    let profile = Profile::new();
    let profile = profile.0.as_os_str();
    for args in [
        [
            "--servo-frame-probe".as_ref(),
            "--profile".as_ref(),
            profile,
        ],
        ["--profile".as_ref(), profile, "--surface-probe".as_ref()],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_cate-browser-host"))
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("run the real browser host");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?} must be rejected");
        assert!(
            !stderr.contains("probe"),
            "{args:?} reached a probe mode: {stderr}"
        );
    }
}

#[test]
fn diagram_operations_require_an_explicit_pinned_stage() {
    let profile = Profile::new();
    let mut disabled = Host::start(&profile.0);
    assert_eq!(disabled.bootstrap(1), Some(BootstrapStatus::Accepted));
    disabled.write(&[OPEN_DIAGRAM]);
    assert!(!disabled.wait().success());
    let empty = Profile::new();
    let mut incomplete = Host::start_with_resource(&profile.0, "--diagram-assets", Some(&empty.0));
    assert_eq!(
        incomplete.bootstrap(2),
        Some(BootstrapStatus::ProfileUnavailable)
    );
    assert!(!incomplete.wait().success());
}

#[test]
#[ignore = "requires the pinned diagram stage through CATE_TEST_DIAGRAM_STAGE"]
fn diagram_origin_serves_only_its_pinned_resource_family_and_source() {
    let stage =
        PathBuf::from(env::var_os("CATE_TEST_DIAGRAM_STAGE").expect("pinned diagram stage"));
    let temp = Profile::new();
    let profile = Profile::new();
    copy_fixture_directory(&stage.join("resources"), &temp.0.join("resources"));
    let mut host = Host::start_with_resource(&profile.0, "--diagram-assets", Some(&temp.0));
    assert_eq!(host.bootstrap(1), Some(BootstrapStatus::Accepted));
    host.write(&[QUERY_RENDERER]);
    assert_eq!(
        RendererStatus::decode(host.read::<1>()[0]),
        Some(RendererStatus::Unavailable)
    );

    let source = b"flowchart LR\nA --> B";
    let mermaid = host.open_diagram(DiagramKind::Mermaid, source);
    let url = |path| format!("{mermaid}/{path}");
    assert_eq!(
        host.diagram_request(&mermaid, &url("diagram.txt"), 15, 3),
        DiagramStatus::Ok as u8
    );
    host.assert_diagram_chunk(DiagramMime::PlainText, source.len() as u64, *b"-->");
    let mermaid_file = temp.0.join("resources/mermaid/mermaid.min.js");
    let bytes = fs::read(&mermaid_file).unwrap();
    assert_eq!(
        host.diagram_request(&mermaid, &url("mermaid/mermaid.min.js"), 0, 4),
        DiagramStatus::Ok as u8
    );
    host.assert_diagram_chunk::<4>(
        DiagramMime::JavaScript,
        bytes.len() as u64,
        bytes[..4].try_into().unwrap(),
    );
    for path in [
        "font/svg.js",
        "mathjax/startup.js",
        "mermaid/LICENSE",
        "font/STIX-OFL.txt",
        "mermaid/%2e%2e/hidden.js",
        "mermaid/../hidden.js",
        "mermaid//mermaid.min.js",
        "mermaid/.hidden.js",
        "diagram.txt?path=/project/file",
        "diagram.txt#fragment",
    ] {
        assert_eq!(
            host.diagram_request(&mermaid, &url(path), 0, 4),
            DiagramStatus::Denied as u8,
            "{path}"
        );
    }
    for external in [
        "https://example.test/worker.js",
        "file:///private/file",
        "data:text/plain,a",
    ] {
        assert_eq!(
            host.diagram_request(&mermaid, external, 0, 4),
            DiagramStatus::Denied as u8
        );
    }
    assert_eq!(
        host.diagram_request(&"x".repeat(DIAGRAM_ORIGIN_BYTES), &url("diagram.txt"), 0, 4),
        DiagramStatus::Denied as u8
    );
    assert_eq!(
        host.diagram_request(
            &mermaid,
            &url("diagram.txt"),
            0,
            MAX_DIAGRAM_CHUNK_BYTES + 1
        ),
        DiagramStatus::InvalidRange as u8
    );
    assert_eq!(
        host.diagram_request(&mermaid, &url("diagram.txt"), u64::MAX, 0),
        DiagramStatus::InvalidRange as u8
    );

    assert_eq!(host.close_diagram(&mermaid), DiagramStatus::Ok as u8);
    assert_eq!(
        host.diagram_request(&mermaid, &url("diagram.txt"), 0, 4),
        DiagramStatus::Unavailable as u8
    );
    assert_eq!(
        host.close_diagram(&mermaid),
        DiagramStatus::Unavailable as u8
    );
    let mathjax = host.open_diagram(DiagramKind::MathJax, b"x^2 + 1");
    assert_ne!(mathjax, mermaid);
    assert_eq!(host.close_diagram(&mermaid), DiagramStatus::Denied as u8);
    let glyph = "font/svg/dynamic/cyrillic.js";
    let path = temp.0.join("resources").join(glyph);
    let bytes = fs::read(&path).unwrap();
    let glyph_url = format!("{mathjax}/{glyph}");
    assert_eq!(
        host.diagram_request(&mathjax, &glyph_url, 0, 4),
        DiagramStatus::Ok as u8
    );
    host.assert_diagram_chunk::<4>(
        DiagramMime::JavaScript,
        bytes.len() as u64,
        bytes[..4].try_into().unwrap(),
    );
    assert_eq!(
        host.diagram_request(&mermaid, &glyph_url, 0, 4),
        DiagramStatus::Denied as u8
    );
    assert_eq!(
        host.diagram_request(&mathjax, &url("diagram.txt"), 0, 4),
        DiagramStatus::Denied as u8
    );
    assert_eq!(
        host.diagram_request(&mathjax, &format!("{mathjax}/mermaid/mermaid.min.js"), 0, 4),
        DiagramStatus::Denied as u8
    );
    fs::write(&path, b"altered").unwrap();
    assert_eq!(
        host.diagram_request(&mathjax, &glyph_url, 0, 4),
        DiagramStatus::Unavailable as u8
    );
    fs::remove_file(&path).unwrap();
    fs::write(temp.0.join(".hidden-glyph"), bytes).unwrap();
    std::os::unix::fs::symlink("../../../../.hidden-glyph", &path).unwrap();
    assert_eq!(
        host.diagram_request(&mathjax, &glyph_url, 0, 4),
        DiagramStatus::Unavailable as u8
    );
    drop(host.child.stdin.take());
    assert!(host.wait().success());

    let mut changed = Host::start_with_resource(&profile.0, "--diagram-assets", Some(&temp.0));
    assert_eq!(
        changed.bootstrap(2),
        Some(BootstrapStatus::ProfileUnavailable)
    );
    assert!(!changed.wait().success());
    let mut oversized = Host::start_with_resource(&profile.0, "--diagram-assets", Some(&stage));
    assert_eq!(oversized.bootstrap(3), Some(BootstrapStatus::Accepted));
    oversized.write(&[OPEN_DIAGRAM, DiagramKind::Mermaid as u8]);
    oversized.write(&(MAX_DIAGRAM_SOURCE_BYTES + 1).to_be_bytes());
    assert!(!oversized.wait().success());
}

fn copy_fixture_directory(source: &Path, target: &Path) {
    fs::create_dir(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_fixture_directory(&entry.path(), &destination);
        } else {
            assert!(
                kind.is_file(),
                "fixture stage contains a non-regular member"
            );
            fs::copy(entry.path(), destination).unwrap();
        }
    }
}

#[test]
#[ignore = "requires a verified PDF.js release stage through CATE_TEST_PDF_STAGE"]
fn pdf_origin_serves_only_the_pinned_viewer_and_admitted_document_ranges() {
    let real_stage =
        PathBuf::from(env::var_os("CATE_TEST_PDF_STAGE").expect("a pinned PDF release stage"));
    let temp = Profile::new();
    let profile = Profile::new();
    let asset_root = "assets/browser/pdf/";
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(real_stage.join("assets/manifest.json")).unwrap())
            .unwrap();
    let representative = |directory: &str, extension: &str| {
        manifest["assets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry["path"].as_str()?.strip_prefix(asset_root))
            .filter(|path| path.starts_with(directory) && path.ends_with(extension))
            .min()
            .expect("pinned PDF release contains the requested asset family")
    };
    let assets = [
        ("build/pdf.mjs", PdfMime::JavaScript),
        ("build/pdf.renderer.mjs", PdfMime::JavaScript),
        ("build/pdf.worker.mjs", PdfMime::JavaScript),
        ("web/viewer.mjs", PdfMime::JavaScript),
        ("web/viewer.css", PdfMime::Css),
        ("web/locale/locale.json", PdfMime::Json),
        (representative("web/locale/", ".ftl"), PdfMime::Fluent),
        (representative("web/images/", ".svg"), PdfMime::Svg),
        ("web/cmaps/78-EUC-H.bcmap", PdfMime::CharacterMap),
        ("web/iccs/CGATS001Compat-v2-micro.icc", PdfMime::Icc),
        (
            "web/standard_fonts/LiberationSans-Regular.ttf",
            PdfMime::TrueType,
        ),
        (
            representative("web/standard_fonts/", ".pfb"),
            PdfMime::Type1,
        ),
        ("web/wasm/jbig2.wasm", PdfMime::Wasm),
        ("web/wasm/openjpeg.wasm", PdfMime::Wasm),
        ("web/wasm/qcms_bg.wasm", PdfMime::Wasm),
        ("web/wasm/jbig2_nowasm_fallback.js", PdfMime::JavaScript),
        ("web/wasm/openjpeg_nowasm_fallback.js", PdfMime::JavaScript),
    ];
    let font_sources = [
        "font-source/liberation-fonts-1.07.4.tar.gz",
        "font-source/fonts-liberation_1.07.4-11.debian.tar.xz",
        "font-source/DEBIAN-COPYRIGHT",
    ];
    for file in ["assets/manifest.json", "assets/browser/pdf/web/viewer.html"]
        .into_iter()
        .map(str::to_owned)
        .chain(assets.iter().map(|(path, _)| format!("{asset_root}{path}")))
        .chain(
            font_sources
                .iter()
                .map(|path| format!("{asset_root}{path}")),
        )
    {
        let destination = temp.0.join(&file);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::copy(real_stage.join(file), destination).unwrap();
    }
    let mut host = Host::start_with_stage(&profile.0, Some(&temp.0));
    assert_eq!(host.bootstrap(1), Some(BootstrapStatus::Accepted));
    host.write(&[QUERY_RENDERER]);
    assert_eq!(
        RendererStatus::decode(host.read::<1>()[0]),
        Some(RendererStatus::Unavailable)
    );

    let document = b"%PDF-1.4\nPrivate sample";
    let origin = host.open_pdf(document);
    let url = |path| format!("{origin}/{path}");
    assert_eq!(
        host.pdf_request(
            &origin,
            true,
            &url("web/viewer.html?file=/document.pdf"),
            0,
            15
        ),
        PdfStatus::Ok as u8
    );
    let viewer = fs::read(real_stage.join("assets/browser/pdf/web/viewer.html")).unwrap();
    host.assert_pdf_chunk::<15>(
        PdfMime::Html,
        viewer.len() as u64,
        viewer[..15].try_into().unwrap(),
    );
    for (path, mime) in assets {
        let bytes = fs::read(real_stage.join(asset_root).join(path)).unwrap();
        let total = bytes.len() as u64;
        assert_eq!(
            host.pdf_request(&origin, false, &url(path), 3, 8),
            PdfStatus::Ok as u8,
            "{path}"
        );
        host.assert_pdf_chunk::<8>(mime, total, bytes[3..11].try_into().unwrap());
        assert_eq!(
            host.pdf_request(&origin, false, &url(path), total - 3, 8),
            PdfStatus::Ok as u8,
            "{path}"
        );
        host.assert_pdf_chunk::<3>(mime, total, bytes[bytes.len() - 3..].try_into().unwrap());
    }
    assert_eq!(
        host.pdf_request(&origin, false, &url("document.pdf"), 5, 7),
        PdfStatus::Ok as u8
    );
    host.assert_pdf_chunk(PdfMime::Pdf, document.len() as u64, *b"1.4\nPri");
    assert_eq!(
        host.pdf_request(&origin, false, &url("document.pdf"), 0, 0),
        PdfStatus::Ok as u8
    );
    host.assert_pdf_chunk(PdfMime::Pdf, document.len() as u64, []);
    assert_eq!(
        host.pdf_request(
            &origin,
            false,
            &url("document.pdf"),
            document.len() as u64 - 2,
            5
        ),
        PdfStatus::Ok as u8
    );
    host.assert_pdf_chunk(PdfMime::Pdf, document.len() as u64, *b"le");
    assert_eq!(
        host.pdf_request(&origin, false, &url("document.pdf"), u64::MAX, 7),
        PdfStatus::InvalidRange as u8
    );
    assert_eq!(
        host.pdf_request(
            &origin,
            false,
            &url("document.pdf"),
            0,
            MAX_PDF_RESOURCE_CHUNK + 1
        ),
        PdfStatus::InvalidRange as u8
    );

    for denied in [
        "document.pdf?path=/workspace/other.pdf",
        "../workspace/other.pdf",
        "web/images/%2e%2e/secret.svg",
        "web/images//name.svg",
        "web/images/missing.svg",
        "web/standard_fonts/LICENSE_LIBERATION",
        "web/compressed.tracemonkey-pldi-09.pdf",
        "web/wasm/quickjs-eval.wasm",
        "build/pdf.sandbox.mjs",
        "web/viewer.html",
    ]
    .into_iter()
    .chain(font_sources)
    {
        assert_eq!(
            host.pdf_request(&origin, false, &url(denied), 0, 5),
            PdfStatus::Denied as u8,
            "{denied}"
        );
    }
    for external in [
        "https://example.test/asset",
        "file:///workspace/another.pdf",
        "data:application/pdf,text",
    ] {
        assert_eq!(
            host.pdf_request(&origin, false, external, 0, 5),
            PdfStatus::Denied as u8
        );
        assert_eq!(
            host.pdf_request(&origin, true, external, 0, 5),
            PdfStatus::Denied as u8
        );
    }
    assert_eq!(
        host.pdf_request(
            &origin,
            true,
            &url("web/viewer.html?file=https://example.test/a.pdf"),
            0,
            5
        ),
        PdfStatus::Denied as u8
    );
    assert_eq!(
        host.pdf_request(
            &"x".repeat(PDF_ORIGIN_BYTES),
            false,
            &url("document.pdf"),
            0,
            5
        ),
        PdfStatus::Denied as u8
    );

    let worker_path = "build/pdf.worker.mjs";
    assert_eq!(
        host.pdf_request(&origin, false, &url(worker_path), 0, 3),
        PdfStatus::Ok as u8
    );
    let worker = temp.0.join("assets/browser/pdf").join(worker_path);
    let worker_bytes = fs::read(&worker).unwrap();
    host.assert_pdf_chunk::<3>(
        PdfMime::JavaScript,
        worker_bytes.len() as u64,
        worker_bytes[..3].try_into().unwrap(),
    );
    let mut altered = worker_bytes.clone();
    *altered.last_mut().unwrap() ^= 1;
    fs::write(&worker, &altered).unwrap();
    assert_eq!(
        host.pdf_request(&origin, false, &url(worker_path), 0, 3),
        PdfStatus::Unavailable as u8
    );
    fs::write(&worker, &worker_bytes).unwrap();
    assert_eq!(
        host.pdf_request(&origin, false, &url(worker_path), 0, 3),
        PdfStatus::Ok as u8
    );
    host.assert_pdf_chunk::<3>(
        PdfMime::JavaScript,
        worker_bytes.len() as u64,
        worker_bytes[..3].try_into().unwrap(),
    );
    fs::remove_file(&worker).unwrap();
    let alias = temp.0.join("worker-alias.mjs");
    fs::write(&alias, worker_bytes).unwrap();
    std::os::unix::fs::symlink("../../../../worker-alias.mjs", &worker).unwrap();
    assert_eq!(
        host.pdf_request(&origin, false, &url(worker_path), 0, 3),
        PdfStatus::Unavailable as u8
    );
    assert_eq!(
        fs::read_dir(&profile.0).unwrap().count(),
        1,
        "no named PDF capture"
    );

    assert_eq!(host.close_pdf(&origin), PdfStatus::Ok as u8);
    assert_eq!(host.close_pdf(&origin), PdfStatus::Unavailable as u8);
    assert_eq!(
        host.pdf_request(&origin, false, &url("document.pdf"), 0, 5),
        PdfStatus::Unavailable as u8
    );
    let next_pdf = b"%PDF-1.7\nNew document";
    let next = host.open_pdf(next_pdf);
    assert_ne!(next, origin);
    assert_eq!(
        host.pdf_request(&next, false, &url("document.pdf"), 0, 5),
        PdfStatus::Denied as u8
    );
    assert_eq!(
        host.pdf_request(&origin, false, &format!("{next}/document.pdf"), 0, 5),
        PdfStatus::Denied as u8
    );
    assert_eq!(host.close_pdf(&origin), PdfStatus::Denied as u8);
    let next_url = format!("{next}/document.pdf");
    assert_eq!(
        host.pdf_request(&next, false, &next_url, 0, next_pdf.len() as u32),
        PdfStatus::Ok as u8
    );
    host.assert_pdf_chunk(PdfMime::Pdf, next_pdf.len() as u64, *next_pdf);
    assert_eq!(host.close_pdf(&next), PdfStatus::Ok as u8);
    assert_eq!(
        host.pdf_request(&next, false, &next_url, 0, 5),
        PdfStatus::Unavailable as u8
    );
    drop(host.child.stdin.take());
    assert!(host.wait().success());

    let manifest = temp.0.join("assets/manifest.json");
    let mut bytes = fs::read(&manifest).unwrap();
    bytes.push(b' ');
    fs::write(manifest, bytes).unwrap();
    let mut host = Host::start_with_stage(&profile.0, Some(&temp.0));
    assert_eq!(host.bootstrap(2), Some(BootstrapStatus::ProfileUnavailable));
    assert!(!host.wait().success());
}

#[test]
#[ignore = "requires a verified PDF.js release stage through CATE_TEST_PDF_STAGE"]
fn pdf_body_eof_releases_its_capture_and_profile() {
    let stage =
        PathBuf::from(env::var_os("CATE_TEST_PDF_STAGE").expect("a pinned PDF release stage"));
    let profile = Profile::new();
    let mut host = Host::start_with_stage(&profile.0, Some(&stage));
    assert_eq!(host.bootstrap(1), Some(BootstrapStatus::Accepted));
    let previous = host.open_pdf(b"%PDF-1.4\nprevious capture");
    assert_eq!(host.close_pdf(&previous), PdfStatus::Ok as u8);

    host.write(&[OPEN_PDF]);
    host.write(&32_u64.to_be_bytes());
    host.write(b"%PDF-1.7\npartial");
    drop(host.child.stdin.take());
    assert!(!host.wait().success(), "an incomplete body must fail");

    let mut entries = fs::read_dir(&profile.0).unwrap();
    assert_eq!(entries.next().unwrap().unwrap().file_name(), "host.lock");
    assert!(entries.next().is_none(), "no named PDF capture may remain");

    let mut successor = Host::start_with_stage(&profile.0, Some(&stage));
    assert_eq!(successor.bootstrap(2), Some(BootstrapStatus::Accepted));
    let previous_url = format!("{previous}/document.pdf");
    assert_eq!(
        successor.pdf_request(&previous, false, &previous_url, 0, 5),
        PdfStatus::Unavailable as u8
    );
    let document = b"%PDF-1.7\nsuccessor capture";
    let current = successor.open_pdf(document);
    assert_ne!(current, previous);
    assert_eq!(
        successor.pdf_request(&previous, false, &previous_url, 0, 5),
        PdfStatus::Denied as u8
    );
    let current_url = format!("{current}/document.pdf");
    assert_eq!(
        successor.pdf_request(&current, false, &current_url, 0, document.len() as u32),
        PdfStatus::Ok as u8
    );
    successor.assert_pdf_chunk(PdfMime::Pdf, document.len() as u64, *document);
    drop(successor.child.stdin.take());
    assert!(successor.wait().success());
}

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let mut random = [0; 16];
        fill_random(&mut random).expect("generate a unique test profile path");
        let path = std::env::temp_dir()
            .canonicalize()
            .expect("resolve the temporary directory")
            .join(format!(
                "cate-browser-test-{:032x}",
                u128::from_ne_bytes(random)
            ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .expect("create a private test profile");
        Self(path)
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Host {
    child: Child,
    replies: Receiver<io::Result<u8>>,
}

impl Host {
    fn start(profile: &Path) -> Self {
        Self::start_with_stage(profile, None)
    }

    fn start_with_stage(profile: &Path, stage: Option<&Path>) -> Self {
        Self::start_with_resource(profile, "--pdf-assets", stage)
    }

    fn start_with_resource(profile: &Path, flag: &str, stage: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cate-browser-host"));
        command.arg("--profile").arg(profile);
        if let Some(stage) = stage {
            command.arg(flag).arg(stage);
        }
        command.env_clear();
        Self::spawn(command, profile)
    }

    fn spawn(mut command: Command, profile: &Path) -> Self {
        let mut child = command
            .current_dir(profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the real browser host");
        let stdout = child.stdout.take().expect("piped browser host output");
        let (send, replies) = mpsc::sync_channel(RECORD_BYTES);
        let _reader = thread::spawn(move || {
            for byte in BufReader::new(stdout).bytes() {
                let failed = byte.is_err();
                if send.send(byte).is_err() || failed {
                    break;
                }
            }
        });
        Self { child, replies }
    }

    fn bootstrap(&mut self, nonce: u8) -> Option<BootstrapStatus> {
        let opening = hello([nonce; NONCE_BYTES]);
        self.write(&opening);
        bootstrap_status(opening, self.read())
    }

    fn open_pdf(&mut self, bytes: &[u8]) -> String {
        self.write(&[OPEN_PDF]);
        self.write(&(bytes.len() as u64).to_be_bytes());
        self.write(bytes);
        assert_eq!(self.read::<1>()[0], PdfStatus::Ok as u8);
        String::from_utf8(self.read::<PDF_ORIGIN_BYTES>().into()).unwrap()
    }

    fn close_pdf(&mut self, origin: &str) -> u8 {
        assert_eq!(origin.len(), PDF_ORIGIN_BYTES);
        let mut request = vec![CLOSE_PDF];
        request.extend_from_slice(origin.as_bytes());
        self.write(&request);
        self.read::<1>()[0]
    }

    fn open_diagram(&mut self, kind: DiagramKind, source: &[u8]) -> String {
        self.write(&[OPEN_DIAGRAM, kind as u8]);
        self.write(&u32::try_from(source.len()).unwrap().to_be_bytes());
        self.write(source);
        assert_eq!(self.read::<1>()[0], DiagramStatus::Ok as u8);
        String::from_utf8(self.read::<DIAGRAM_ORIGIN_BYTES>().into()).unwrap()
    }

    fn close_diagram(&mut self, origin: &str) -> u8 {
        assert_eq!(origin.len(), DIAGRAM_ORIGIN_BYTES);
        self.write(&[CLOSE_DIAGRAM]);
        self.write(origin.as_bytes());
        self.read::<1>()[0]
    }

    fn diagram_request(&mut self, origin: &str, url: &str, offset: u64, size: u32) -> u8 {
        assert_eq!(origin.len(), DIAGRAM_ORIGIN_BYTES);
        self.write(&[READ_DIAGRAM_RESOURCE]);
        self.write(origin.as_bytes());
        self.write(&u16::try_from(url.len()).unwrap().to_be_bytes());
        self.write(url.as_bytes());
        self.write(&offset.to_be_bytes());
        self.write(&size.to_be_bytes());
        self.read::<1>()[0]
    }

    fn assert_diagram_chunk<const N: usize>(&self, mime: DiagramMime, total: u64, bytes: [u8; N]) {
        assert_eq!(self.read::<1>()[0], mime as u8);
        assert_eq!(u64::from_be_bytes(self.read()), total);
        assert_eq!(u32::from_be_bytes(self.read()), N as u32);
        assert_eq!(self.read::<N>(), bytes);
    }

    fn pdf_request(
        &mut self,
        origin: &str,
        navigation: bool,
        url: &str,
        offset: u64,
        size: u32,
    ) -> u8 {
        assert_eq!(origin.len(), PDF_ORIGIN_BYTES);
        self.write(&[READ_PDF_RESOURCE]);
        self.write(origin.as_bytes());
        self.write(&[u8::from(navigation)]);
        self.write(&u16::try_from(url.len()).unwrap().to_be_bytes());
        self.write(url.as_bytes());
        self.write(&offset.to_be_bytes());
        self.write(&size.to_be_bytes());
        self.read::<1>()[0]
    }

    fn assert_pdf_chunk<const N: usize>(&self, mime: PdfMime, total: u64, bytes: [u8; N]) {
        assert_eq!(self.read::<1>()[0], mime as u8);
        assert_eq!(u64::from_be_bytes(self.read()), total);
        assert_eq!(u32::from_be_bytes(self.read()), N as u32);
        assert_eq!(self.read::<N>(), bytes);
    }

    fn write(&mut self, data: &[u8]) {
        self.child
            .stdin
            .as_mut()
            .expect("piped browser host input")
            .write_all(data)
            .expect("write browser host request");
    }

    fn read<const N: usize>(&self) -> [u8; N] {
        let deadline = Instant::now() + DEADLINE;
        std::array::from_fn(|_| {
            self.replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("browser host sent a complete reply before the deadline")
                .expect("read browser host reply")
        })
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(status) = self.child.try_wait().expect("check browser host exit") {
                return status;
            }
            assert!(Instant::now() < deadline, "browser host did not exit");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
