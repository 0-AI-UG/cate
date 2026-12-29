#![cfg(unix)]
#[path = "local_workspace/phase2_desktop_trust.rs"]
mod phase2_desktop_trust;
#[path = "local_workspace/phase2_runtime_capability.rs"]
mod phase2_runtime_capability;
#[cfg(all(target_os = "macos", feature = "native-ui", feature = "e2e"))]
#[path = "local_workspace/phase2_web_security.rs"]
mod phase2_web_security;

#[path = "local_workspace/open_workspaces.rs"]
mod open_workspaces;
#[path = "local_workspace/outages.rs"]
mod outages;

use cate_client::ReconnectState;
use cate_desktop::{
    DesktopBundledEngineConfig, DesktopDevice, DesktopDeviceConfig, DesktopFeedConfig,
    DesktopOpeningWorkspace, DesktopTrustPrompt, DesktopWorkspace, DesktopWorkspaceConnection,
    DeviceEnginePins, DeviceIdentity, DocumentTransportError, EngineReleaseFeed,
    EngineReleaseSource, IdleUpdateProgress, IdleUpdateResult, InstalledEngineVerifier,
    LocalReconnectSession, LocalSelectedWorkspace, LocalWorkspaceHost, RuntimeJobEvent,
    SelectedWorkspaceProgress, open_installed_local_workspace, open_local_workspace,
};
use cate_foundation::{
    EngineFeedManifest, EngineInstallError, EngineReleaseChannel, EngineReleaseManifest,
    EngineRetirement, FileLockMode, InstalledEngine, PrivateFileLock, SigningKey,
    VerifiedEngineRelease, engine_feed_signing_message, engine_release_signing_message,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_protocol::ClientDeclaration;
use cate_test_support::TestRun;
use std::{
    fs,
    future::Future,
    io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::timeout;
struct Jobs(LocalWorkspaceHost);
struct Children(Vec<std::process::Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
impl Drop for Jobs {
    fn drop(&mut self) {
        let _ = self.0.reap();
        if let Ok(children) = self.0.try_finish_exit() {
            for mut child in children {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), test)
                .await
                .expect("local workspace boot deadline");
        });
}
fn fixture() -> (TestRun, WorkspacePaths) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project ' with spaces");
    std::fs::create_dir(&project).unwrap();
    let paths = WorkspacePaths::new(
        &project,
        &DataPaths::new(&fixture.root().join("d")).unwrap(),
    )
    .unwrap();
    (fixture, paths)
}
fn executable() -> PathBuf {
    PathBuf::from(
        std::env::var_os("CATE_TEST_ENGINE")
            .expect("use cargo xtask test to inject the current Cargo-built engine"),
    )
}
fn install_fixture(root: &Path, source: &Path) -> InstalledEngine {
    install_declared(root, source, |_| {})
}
fn install_declared(
    root: &Path,
    source: &Path,
    change: impl FnOnce(&mut EngineReleaseManifest),
) -> InstalledEngine {
    install_declared_and_key(root, source, change).0
}
fn install_declared_and_key(
    root: &Path,
    source: &Path,
    change: impl FnOnce(&mut EngineReleaseManifest),
) -> (InstalledEngine, [u8; 44]) {
    let (key, _) = SigningKey::generate().unwrap();
    (
        install_with_signer(root, source, &key, change),
        *key.public_key(),
    )
}

fn install_with_signer(
    root: &Path,
    source: &Path,
    key: &SigningKey,
    change: impl FnOnce(&mut EngineReleaseManifest),
) -> InstalledEngine {
    prepare_private_directory(root).unwrap();
    let (length, digest) =
        cate_foundation::sha256_reader(std::fs::File::open(source).unwrap()).unwrap();
    let mut manifest = EngineReleaseManifest {
        format: 1,
        build: cate_protocol::BuildInfo::default()
            .id
            .expect("use cargo xtask test"),
        version: env!("CARGO_PKG_VERSION").into(),
        compatibility: cate_protocol::COMPATIBILITY_VERSION,
        target: cate_protocol::BuildInfo::default().target,
        binary_size: length,
        binary_sha256: cate_foundation::sha256_hex_digest(digest),
    };
    change(&mut manifest);
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let signature = key
        .sign(&engine_release_signing_message(&bytes).unwrap())
        .unwrap();
    VerifiedEngineRelease::verify(
        &bytes,
        &signature,
        key.public_key(),
        &manifest.build,
        &manifest.target,
    )
    .unwrap()
    .install(root, std::fs::File::open(source).unwrap())
    .unwrap()
}

#[test]
fn installed_boot_refuses_signed_wrong_metadata_and_the_real_cli_before_workspace_state() {
    run(async {
        let (fixture, paths) = fixture();
        let verifier = InstalledEngineVerifier::new();
        for change in 0..5 {
            let source = if change == 4 {
                PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("use cargo xtask test"))
            } else {
                executable()
            };
            let installed = install_declared(
                &fixture.root().join(format!("bad-release-{change}")),
                &source,
                |manifest| match change {
                    0 => manifest.build = "another-build".into(),
                    1 => manifest.version = "999.0.0".into(),
                    2 => manifest.compatibility += 1,
                    3 => manifest.target = "another-target".into(),
                    _ => {}
                },
            );
            let mut candidate = None;
            let recovery = fixture.root().join(format!("recovery-{change}"));
            let declaration = ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "metadata refusal".into(),
                features: vec![],
            };
            let result = open_installed_local_workspace(
                &verifier,
                &paths,
                &installed,
                recovery.clone(),
                declaration,
                &mut candidate,
                Duration::from_secs(1),
            )
            .await;
            let expected = if change == 4 {
                cate_protocol::EngineMetadataError::WrongArtifact
            } else {
                cate_protocol::EngineMetadataError::Mismatch
            };
            assert!(
                matches!(result, Err(DocumentTransportError::EngineMetadata(error)) if error == expected)
            );
            assert!(candidate.is_none());
            assert!(!recovery.exists());
            assert!(!paths.directory().exists());
        }
    });
}

#[test]
fn a_runtime_that_stops_between_the_probe_and_the_connection_is_started_again() {
    run(async {
        let (fixture, paths) = fixture();
        let installed = install_fixture(&fixture.root().join("release"), &executable());
        for directory in [
            paths.data_root(),
            &paths.data_root().join("workspaces"),
            paths.directory(),
        ] {
            prepare_private_directory(directory).unwrap();
        }
        let stopping = cate_transport::LocalListener::bind(&paths.socket()).unwrap();
        let mut candidate = None;
        let verifier = InstalledEngineVerifier::new();
        let opening = open_installed_local_workspace(
            &verifier,
            &paths,
            &installed,
            fixture.root().join("recovery"),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "reopening client".into(),
                features: vec![],
            },
            &mut candidate,
            Duration::from_secs(1),
        );
        let answers_once = async {
            let probe = stopping.accept().await.unwrap();
            cate_transport::NegotiatedConnection::accept(
                probe,
                cate_protocol::VersionInfo::default(),
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
            drop(stopping.accept().await.unwrap());
            drop(stopping);
        };
        let (opened, ()) = tokio::join!(opening, answers_once);
        let mut client = opened.unwrap();
        live(&mut client).await;
        drop(client);
        let mut started = candidate.expect("a runtime was started");
        started.kill().unwrap();
        started.wait().unwrap();
    });
}

async fn live(driver: &mut LocalReconnectSession) {
    while !matches!(driver.state(), ReconnectState::Live { .. }) {
        assert!(
            !matches!(
                driver.state(),
                ReconnectState::Blocked { .. } | ReconnectState::Stopped
            ),
            "{:?}",
            driver.failure()
        );
        decline_fixture_trust(driver);
        driver.step().await.unwrap();
    }
}
fn decline_fixture_trust(driver: &mut LocalReconnectSession) {
    if driver.session().core().state() == cate_client::DocumentConnectionState::Live
        && driver
            .session()
            .trust()
            .is_some_and(|trust| trust.state() == cate_client::TrustState::AwaitingDecision)
    {
        driver.decide_trust(false).unwrap();
    }
}

#[test]
#[ignore = "requires the pinned PDF stage and a Cargo-built browser host"]
fn browser_pdf_host_reads_an_admitted_workspace_snapshot() {
    use cate_protocol::{
        browser_host::{PdfMime, RendererStatus},
        file_rpc::{FilePath, FileSourcePage},
    };
    const CLIENT_NAME: &str = "workspace PDF fixture";

    async fn observe_page(workspace: &mut DesktopWorkspaceConnection) -> FileSourcePage {
        let client = workspace.client_mut().unwrap();
        let listing = client
            .open_directory(cate_desktop::FilesView::new(1), FilePath::Utf8(".".into()))
            .unwrap();
        loop {
            if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                assert_eq!(page.listing, listing);
                assert!(
                    page.page
                        .entries
                        .iter()
                        .any(|entry| { entry.name == FilePath::UnixBytes(b"report.pdf".to_vec()) })
                );
                return FileSourcePage {
                    listing: page.page.listing,
                    page: page.page.page,
                };
            }
            client.step().await.unwrap();
        }
    }

    async fn await_live(workspace: &mut DesktopWorkspaceConnection, host: &LocalWorkspaceHost) {
        while !matches!(
            workspace.client().unwrap().state(),
            ReconnectState::Live { .. }
        ) {
            let client = workspace.client_mut().unwrap();
            if client.session().core().state() == cate_client::DocumentConnectionState::Live
                && client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == cate_client::TrustState::AwaitingDecision)
            {
                client.decide_trust(true).unwrap();
            }
            Box::pin(workspace.step(host)).await.unwrap();
        }
    }

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let file = paths.workspace().join("report.pdf");
        let mut original = b"%PDF-1.7\nfixture page\n".to_vec();
        original.resize(2 * cate_protocol::BULK_WINDOW_BYTES as usize, b' ');
        original.extend_from_slice(b"%%EOF\n");
        fs::write(&file, &original).unwrap();
        fs::write(paths.workspace().join("invalid.pdf"), b"invalid PDF").unwrap();
        fs::write(fixture.root().join("outside.pdf"), b"%PDF-1.7\nprivate").unwrap();
        let engine_root = fixture.root().join("engines");
        let (engine, key) = install_declared_and_key(&engine_root, &executable(), |_| {});
        let mut device = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root,
            release_key: key,
            client_name: CLIENT_NAME.into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = device.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &engine)
            .await
            .unwrap();
        let mut workspace = DesktopWorkspaceConnection::Local(Box::new(
            workspaces.open(paths.workspace()).await.unwrap(),
        ));
        await_live(&mut workspace, workspaces.host()).await;

        let browser = PathBuf::from(std::env::var_os("CATE_TEST_BROWSER_HOST").unwrap());
        let stage = PathBuf::from(std::env::var_os("CATE_TEST_PDF_STAGE").unwrap());
        let pdf = |name: &str| FilePath::Utf8(name.to_owned());
        assert!(
            workspaces
                .open_workspace_pdf(&mut workspace, &browser, &stage, pdf("../outside.pdf"))
                .await
                .is_err()
        );
        assert!(matches!(
            workspaces
                .open_workspace_pdf(&mut workspace, &browser, &stage, pdf("invalid.pdf"))
                .await,
            Err(error) if error.kind() == io::ErrorKind::InvalidData
        ));
        assert!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .is_err()
        );
        let stale = observe_page(&mut workspace).await;
        let staged = paths.workspace().join("replacement.pdf");
        fs::write(&staged, &original).unwrap();
        fs::rename(staged, &file).unwrap();
        let listed_pdf = FilePath::UnixBytes(b"report.pdf".to_vec());
        assert!(
            workspaces
                .open_listed_workspace_pdf(
                    &mut workspace,
                    &browser,
                    &stage,
                    listed_pdf.clone(),
                    stale,
                )
                .await
                .is_err()
        );
        assert!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .is_err()
        );
        let observed = observe_page(&mut workspace).await;
        let first = workspaces
            .open_listed_workspace_pdf(&mut workspace, &browser, &stage, listed_pdf, observed)
            .await
            .unwrap();
        let pid = workspaces
            .open_browser_host(&workspace, &browser)
            .await
            .unwrap();
        let replacement = b"%PDF-1.7\nupdated capture\n";
        fs::write(&file, replacement).unwrap();
        let chunk = workspaces
            .read_workspace_pdf(
                &workspace,
                &first,
                false,
                &first.origin().document_url(),
                5,
                8,
            )
            .await
            .unwrap();
        assert_eq!(chunk.mime, PdfMime::Pdf);
        assert_eq!(chunk.offset, 5);
        assert_eq!(chunk.total, original.len() as u64);
        assert_eq!(chunk.bytes, original[5..13]);
        let tail = (original.len() - 8) as u64;
        assert_eq!(
            workspaces
                .read_workspace_pdf(
                    &workspace,
                    &first,
                    false,
                    &first.origin().document_url(),
                    tail,
                    8,
                )
                .await
                .unwrap()
                .bytes,
            original[tail as usize..]
        );
        assert_eq!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .unwrap(),
            RendererStatus::Unavailable
        );

        let second = workspaces
            .open_workspace_pdf(&mut workspace, &browser, &stage, pdf("report.pdf"))
            .await
            .unwrap();
        assert!(first.origin() != second.origin());
        assert_eq!(
            workspaces
                .open_browser_host(&workspace, &browser)
                .await
                .unwrap(),
            pid
        );
        assert!(
            workspaces
                .close_workspace_pdf(&workspace, &first)
                .await
                .is_err()
        );
        let pins = workspaces.engine_pins().clone();
        let mut sibling = DesktopWorkspaceConnection::Local(Box::new(
            workspaces
                .host()
                .open_selected(
                    &paths,
                    move || std::future::ready(Ok(pins.clone())),
                    key,
                    fixture.root().join("sibling-recovery"),
                    workspaces
                        .identity()
                        .declaration(CLIENT_NAME.into(), vec![])
                        .unwrap(),
                    Duration::from_secs(1),
                )
                .await
                .unwrap(),
        ));
        await_live(&mut sibling, workspaces.host()).await;
        assert_eq!(
            workspaces
                .open_browser_host(&sibling, &browser)
                .await
                .unwrap(),
            pid
        );
        assert!(matches!(
            workspaces.close_workspace_pdf(&sibling, &second).await,
            Err(error) if error.kind() == io::ErrorKind::NotConnected
        ));
        sibling.client_mut().unwrap().stop();
        drop(sibling);
        assert_eq!(
            workspaces
                .read_workspace_pdf(
                    &workspace,
                    &second,
                    false,
                    &second.origin().document_url(),
                    0,
                    256
                )
                .await
                .unwrap()
                .bytes,
            replacement
        );
        let client = workspace.client_mut().unwrap();
        client.stop();
        client.persist().await.unwrap();
        assert!(matches!(
            workspaces.read_workspace_pdf(&workspace, &second, false, &second.origin().document_url(), 0, 256).await,
            Err(error) if error.kind()==io::ErrorKind::NotConnected
        ));
        workspaces
            .close_workspace_pdf(&workspace, &second)
            .await
            .unwrap();
        workspaces.close_browser_host(&workspace).await.unwrap();
        assert!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .is_err()
        );
        drop(Children(device.finish_exit().await.unwrap()));
    }));
}

#[test]
#[ignore = "requires the pinned diagram stage and Cargo-built browser host"]
fn browser_diagram_host_retires_a_workspace_attachment_and_reaps_on_close() {
    use cate_desktop::{DesktopBrowserHostConfig, MarkdownDiagramBlock};
    use cate_protocol::browser_host::{DiagramKind, DiagramMime, RendererStatus};
    use rustix::process::{Pid, test_kill_process};
    use std::sync::Arc;

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let browser = PathBuf::from(std::env::var_os("CATE_TEST_BROWSER_HOST").unwrap());
        let stage = PathBuf::from(std::env::var_os("CATE_TEST_DIAGRAM_STAGE").unwrap());
        let pdf_stage = std::env::var_os("CATE_TEST_PDF_STAGE").map(PathBuf::from);
        let engine_root = fixture.root().join("engines");
        let (engine, key) = install_declared_and_key(&engine_root, &executable(), |_| {});
        let mut device = DesktopDevice::open_with_browser_host(
            DesktopDeviceConfig {
                data_root: paths.data_root().to_owned(),
                engine_root,
                release_key: key,
                client_name: "workspace diagram fixture".into(),
                client_features: vec![],
                idle_grace: Duration::from_secs(30),
                feed: None,
                bundled_engine: None,
            },
            Some(DesktopBrowserHostConfig {
                executable: browser.clone(),
                pdf_assets: pdf_stage.clone(),
                diagram_assets: Some(stage.clone()),
                routed_pages: false,
            }),
        )
        .await
        .unwrap();
        let workspaces = device.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &engine)
            .await
            .unwrap();
        let mut workspace = DesktopWorkspaceConnection::Local(Box::new(
            workspaces.open(paths.workspace()).await.unwrap(),
        ));
        while !matches!(
            workspace.client().unwrap().state(),
            ReconnectState::Live { .. }
        ) {
            let client = workspace.client_mut().unwrap();
            if client.session().core().state() == cate_client::DocumentConnectionState::Live
                && client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == cate_client::TrustState::AwaitingDecision)
            {
                client.decide_trust(true).unwrap();
            }
            Box::pin(workspace.step(workspaces.host())).await.unwrap();
        }
        let attachment = workspace
            .client()
            .unwrap()
            .agent_notification_connection()
            .unwrap();
        let source = "flowchart LR\nA --> B\n";
        let fence = format!("```m&#101;rmaid\n{source}```\n");
        let markdown: Arc<str> = Arc::from(format!("{fence}\n{fence}"));
        let block = |markdown, span| {
            MarkdownDiagramBlock::from_parsed_fence(
                markdown,
                span,
                DiagramKind::Mermaid,
                source.to_owned(),
            )
            .unwrap()
        };
        let current = block(Arc::clone(&markdown), 0..fence.len());
        let editor = 7;
        let selection = workspaces
            .retain_workspace_markdown_diagram(
                &workspace,
                editor,
                block(Arc::clone(&markdown), 0..fence.len()),
            )
            .unwrap();
        assert!(matches!(
            workspaces
                .open_ready_workspace_markdown_diagram(&workspace, editor + 1, &current, &selection)
                .await,
            Err(error) if error.kind() == io::ErrorKind::Interrupted
        ));
        assert!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .is_err()
        );
        assert!(
            workspaces
                .open_ready_workspace_markdown_diagram(&workspace, editor, &current, &selection)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .unwrap(),
            RendererStatus::Unavailable
        );

        let first = workspaces
            .open_workspace_diagram(&workspace, &browser, &stage, DiagramKind::Mermaid, source)
            .await
            .unwrap();
        let pid = Pid::from_raw(
            workspaces
                .open_browser_host(&workspace, &browser)
                .await
                .unwrap()
                .try_into()
                .unwrap(),
        )
        .unwrap();
        if let Some(stage) = pdf_stage {
            let document = b"%PDF-1.7\nshared host fixture\n";
            fs::write(paths.workspace().join("report.pdf"), document).unwrap();
            let pdf = workspaces
                .open_workspace_pdf(
                    &mut workspace,
                    &browser,
                    &stage,
                    cate_protocol::file_rpc::FilePath::Utf8("report.pdf".into()),
                )
                .await
                .unwrap();
            let chunk = workspaces
                .read_workspace_pdf(&workspace, &pdf, false, &pdf.origin().document_url(), 0, 64)
                .await
                .unwrap();
            assert_eq!(chunk.bytes, document);
            assert_eq!(
                workspaces
                    .open_browser_host(&workspace, &browser)
                    .await
                    .unwrap(),
                u32::try_from(pid.as_raw_pid()).unwrap()
            );
            workspaces
                .close_workspace_pdf(&workspace, &pdf)
                .await
                .unwrap();
        }
        let result = workspaces
            .read_workspace_diagram(&workspace, &first, &first.origin().source_url(), 0, 1024)
            .await
            .unwrap();
        assert_eq!(result.mime, DiagramMime::PlainText);
        assert_eq!(result.bytes, source.as_bytes());
        assert_eq!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .unwrap(),
            RendererStatus::Unavailable
        );

        assert!(
            workspaces
                .open_ready_workspace_markdown_diagram(&workspace, editor, &current, &selection)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            workspaces
                .read_workspace_diagram(&workspace, &first, &first.origin().source_url(), 0, 1024)
                .await
                .unwrap()
                .bytes,
            source.as_bytes(),
        );
        let sibling = block(Arc::clone(&markdown), fence.len() + 1..markdown.len());
        let new_snapshot = block(Arc::from(markdown.as_ref()), 0..fence.len());
        for (current_editor, current_block) in [
            (editor + 1, &current),
            (editor, &sibling),
            (editor, &new_snapshot),
        ] {
            assert!(matches!(
                workspaces
                    .open_ready_workspace_markdown_diagram(
                        &workspace, current_editor, current_block, &selection,
                    )
                    .await,
                Err(error) if error.kind() == io::ErrorKind::Interrupted
            ));
        }

        let client = workspace.client_mut().unwrap();
        client.retry().unwrap();
        live(client).await;
        let refreshed = client.agent_notification_connection().unwrap();
        assert_ne!(
            refreshed.0, attachment.0,
            "reattachment must change generation"
        );
        assert_eq!(refreshed.1, attachment.1, "the runtime remains the same");
        assert!(matches!(
            workspaces
                .open_ready_workspace_markdown_diagram(&workspace, editor, &current, &selection)
                .await,
            Err(error) if error.kind() == io::ErrorKind::Interrupted
        ));
        assert!(matches!(
            workspaces.read_workspace_diagram(&workspace, &first, &first.origin().source_url(), 0, 1024).await,
            Err(error) if error.kind() == io::ErrorKind::NotConnected
        ));
        let next = workspaces
            .open_workspace_diagram(
                &workspace,
                &browser,
                &stage,
                DiagramKind::MathJax,
                "x^2 + 1",
            )
            .await
            .unwrap();
        assert!(first.origin() != next.origin());
        assert!(matches!(
            workspaces.close_workspace_diagram(&workspace, &first).await,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied
        ));
        assert_eq!(
            workspaces
                .read_workspace_diagram(&workspace, &next, &next.origin().source_url(), 0, 1024)
                .await
                .unwrap()
                .bytes,
            b"x^2 + 1"
        );
        assert_eq!(
            workspaces
                .open_browser_host(&workspace, &browser)
                .await
                .unwrap(),
            u32::try_from(pid.as_raw_pid()).unwrap()
        );
        workspaces.close_browser_host(&workspace).await.unwrap();
        assert_eq!(test_kill_process(pid), Err(rustix::io::Errno::SRCH));
        assert!(
            workspaces
                .browser_renderer_status(&workspace)
                .await
                .is_err()
        );
        let client = workspace.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(Children(device.finish_exit().await.unwrap()));
    }));
}

#[test]
fn idle_workspace_update_replaces_the_verified_engine_and_recovers_the_document() {
    run(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let previous = install_update_source(&root);
        let requested = install_fixture(&root, &executable());
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![152],
            name: "update fixture".into(),
            features: vec![],
        };
        let idle = Duration::from_secs(1);
        let host = Jobs(LocalWorkspaceHost::new());
        let mut initial = host.0.reserve(&paths).unwrap();
        let mut client = Box::new(
            Box::pin(initial.open(
                &previous,
                fixture.root().join("client"),
                declaration.clone(),
                idle,
            ))
            .await
            .unwrap(),
        );
        drop(initial);
        live(&mut client).await;
        let epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        assert_eq!(
            client
                .session()
                .peer_version()
                .unwrap()
                .build
                .as_ref()
                .unwrap()
                .id
                .as_deref(),
            Some("cate-test-update-source")
        );
        let mut observer_job = host.0.reserve(&paths).unwrap();
        let mut observer = Box::new(
            Box::pin(observer_job.open(
                &previous,
                fixture.root().join("observer"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![153],
                    name: "update observer".into(),
                    features: vec![],
                },
                idle,
            ))
            .await
            .unwrap(),
        );
        drop(observer_job);
        live(&mut observer).await;
        let mut replacement = host.0.reserve(&paths).unwrap();
        assert_eq!(
            Box::pin(replacement.update_idle(&mut client, &requested, idle, |_| {}))
                .await
                .unwrap(),
            IdleUpdateResult::Shared
        );
        assert!(replacement.pid().unwrap().is_none());
        observer.stop();
        observer.persist().await.unwrap();
        drop(observer);
        let panel = cate_model::PanelId::new("update-document").unwrap();
        client
            .submit(cate_model::Batch {
                operations: vec![cate_model::Operation::CreatePanel {
                    id: panel.clone(),
                    panel: cate_model::Panel {
                        kind: cate_model::PanelKind::Surface,
                        title: "saved".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: cate_model::PlacementTarget::window(cate_model::WindowId::main()),
                }],
                discard: Default::default(),
            })
            .unwrap();
        while client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .sequence
            == 0
        {
            client.step().await.unwrap();
        }
        let mut progress = Vec::new();
        loop {
            match Box::pin(
                replacement
                    .update_idle(&mut client, &requested, idle, |stage| progress.push(stage)),
            )
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "idle update failed after {progress:?}: {error}; runtime log: {:?}",
                    std::fs::read_to_string(paths.directory().join("runtime.log"))
                )
            }) {
                IdleUpdateResult::Shared | IdleUpdateResult::Busy => {
                    progress.clear();
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                IdleUpdateResult::Updated => break,
                other => panic!("unexpected idle update result {other:?}"),
            }
        }
        assert_eq!(
            progress,
            [
                IdleUpdateProgress::Checking,
                IdleUpdateProgress::Verifying,
                IdleUpdateProgress::Stopping,
                IdleUpdateProgress::Launching,
                IdleUpdateProgress::Synchronizing,
            ]
        );
        assert!(replacement.pid().unwrap().is_some());
        drop(replacement);
        let confirmed = client.session().core().projection().unwrap().confirmed();
        assert_ne!(confirmed.epoch, epoch);
        assert!(confirmed.document.panels.contains_key(&panel));
        assert_eq!(
            client.session().peer_version(),
            Some(&cate_protocol::VersionInfo::default())
        );
        assert_eq!(
            client.session().trust().unwrap().state(),
            cate_client::TrustState::Untrusted
        );
        assert!(client.session().workspace_ready());
        client.stop();
        client.persist().await.unwrap();
        timeout(Duration::from_secs(5), async {
            while host.0.tracked_jobs().unwrap() != 0 {
                for event in host.0.step().await.unwrap() {
                    assert!(
                        matches!(event, RuntimeJobEvent::Exited { status, .. } if status.success())
                    );
                }
            }
        })
        .await
        .unwrap();
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    });
}

fn install_update_source(root: &Path) -> InstalledEngine {
    let (signer, _) = SigningKey::generate().unwrap();
    install_update_source_with_signer(root, &signer)
}

#[test]
fn failed_engine_activation_can_restore_the_reviewed_previous_selection() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let device = fixture.root().join("device");
        let recovery = fixture.root().join("client");
        let (signer, _) = SigningKey::generate().unwrap();
        let previous = install_update_source_with_signer(&root, &signer);
        let requested = install_with_signer(&root, &executable(), &signer, |_| {});
        let previous_manifest = previous.release().manifest();
        let failed_build = &requested.release().manifest().build;
        let target = previous_manifest.target.clone();
        let verifier = InstalledEngineVerifier::new();
        let pins = DeviceEnginePins::initialize(device.clone(), root.clone(), target.clone())
            .await
            .unwrap();
        assert!(pins.select_current(&verifier, &previous).await.unwrap());
        let host = Jobs(LocalWorkspaceHost::new());
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![156],
            name: "engine activation fixture".into(),
            features: vec![],
        };
        let idle = Duration::from_secs(1);
        let mut initial = host.0.reserve(&paths).unwrap();
        let mut client = initial
            .open(&previous, recovery.clone(), declaration.clone(), idle)
            .await
            .unwrap();
        drop(initial);
        live(&mut client).await;
        let panel = cate_model::PanelId::new("activation-document").unwrap();
        let old_epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        let old_version = client.session().peer_version().unwrap().clone();
        client
            .submit(cate_model::Batch {
                operations: vec![cate_model::Operation::CreatePanel {
                    id: panel.clone(),
                    panel: cate_model::Panel {
                        kind: cate_model::PanelKind::Surface,
                        title: "Preserved through activation failure".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: cate_model::PlacementTarget::window(cate_model::WindowId::main()),
                }],
                discard: Default::default(),
            })
            .unwrap();
        while client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .sequence
            == 0
        {
            client.step().await.unwrap();
        }
        assert!(pins.select_current(&verifier, &requested).await.unwrap());

        let endpoint = paths.socket();
        let mut update = host.0.reserve(&paths).unwrap();
        let failure = loop {
            match Box::pin(update.update_idle(&mut client, &requested, idle, |stage| {
                if stage == IdleUpdateProgress::Launching {
                    // A competing path arrives after the old runtime has exited
                    // and relinquished its socket. Startup must leave it alone.
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&endpoint)
                        .unwrap();
                }
            }))
            .await
            {
                Ok(IdleUpdateResult::Shared | IdleUpdateResult::Busy) => {
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
                Err(failure) => break failure,
                Ok(result) => panic!("interrupted activation completed as {result:?}"),
            }
        };
        assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied, "{failure}");
        assert!(endpoint.is_file());
        assert!(update.pid().unwrap().is_none());
        assert_eq!(pins.current().await.unwrap().as_ref(), Some(failed_build));
        assert!(
            pins.restore_selection(&verifier, "another-selection", &previous)
                .await
                .is_err()
        );
        assert_eq!(pins.current().await.unwrap().as_ref(), Some(failed_build));
        assert!(
            pins.restore_selection(&verifier, failed_build, &previous)
                .await
                .unwrap()
        );
        let reopened = DeviceEnginePins::open(device, root, target).await.unwrap();
        assert_eq!(
            reopened.current().await.unwrap().as_ref(),
            Some(&previous_manifest.build)
        );
        assert!(endpoint.is_file());
        fs::remove_file(&endpoint).unwrap();

        drop(update);
        client.leave().await;
        client.persist().await.unwrap();
        drop(client);
        let mut startup = host.0.reserve(&paths).unwrap();
        let mut restored = startup
            .open_selected(
                std::future::ready(Ok(reopened)),
                *signer.public_key(),
                recovery,
                declaration,
                idle,
            )
            .await
            .unwrap();
        drop(startup);
        live(&mut restored).await;
        assert_eq!(restored.session().peer_version(), Some(&old_version));
        let confirmed = restored.session().core().projection().unwrap().confirmed();
        assert_ne!(confirmed.epoch, old_epoch);
        assert_eq!(
            confirmed.document.panels[&panel].title,
            "Preserved through activation failure"
        );
        restored.stop();
        restored.persist().await.unwrap();
        drop(restored);
        wait_for_runtime_reaping(&host.0).await;
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}

fn install_update_source_with_signer(root: &Path, signer: &SigningKey) -> InstalledEngine {
    let source = PathBuf::from(
        std::env::var_os("CATE_TEST_UPDATE_SOURCE_ENGINE").expect("use cargo xtask test"),
    );
    install_with_signer(root, &source, signer, |manifest| {
        manifest.build = "cate-test-update-source".into();
        manifest.version =
            std::env::var("CATE_TEST_UPDATE_SOURCE_VERSION").expect("use cargo xtask test");
    })
}

fn native_engine_recovery_paths() -> (PathBuf, PathBuf, PathBuf) {
    let fixture = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
    let engines = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_ENGINE_ROOT").unwrap());
    let data = DataPaths::new(&fixture.join("d")).unwrap();
    (fixture, engines, data.device)
}

#[test]
#[ignore = "fixture producer for the signed runtime lifecycle probe"]
fn seed_native_desktop_runtime_lifecycle_fixture() {
    use std::io::Read;

    run(async {
        let (_, root, device) = native_engine_recovery_paths();
        let mut secret = Vec::new();
        std::io::stdin().take(257).read_to_end(&mut secret).unwrap();
        let signer = SigningKey::from_pkcs8(&secret).unwrap();
        secret.fill(0);
        let installed = install_with_signer(&root, &executable(), &signer, |_| {});
        let pins = DeviceEnginePins::initialize(
            device,
            root,
            installed.release().manifest().target.clone(),
        )
        .await
        .unwrap();
        assert!(
            pins.select_current(&InstalledEngineVerifier::new(), &installed)
                .await
                .unwrap()
        );
    });
}

#[test]
#[ignore = "fixture producer for test-update --scenario packaged-app-recovery"]
fn seed_packaged_app_recovery_engine() {
    run(async {
        let (fixture, root, device) = native_engine_recovery_paths();
        let (installed, public_key) = install_declared_and_key(&root, &executable(), |_| {});
        let target = installed.release().manifest().target.clone();
        let pins = DeviceEnginePins::initialize(device, root, target)
            .await
            .unwrap();
        assert!(
            pins.select_current(&InstalledEngineVerifier::new(), &installed)
                .await
                .unwrap()
        );
        fs::write(fixture.join("app-recovery-engine.spki"), public_key).unwrap();
    });
}

#[test]
#[ignore = "fixture assertion for test-update --scenario packaged-app-recovery"]
fn verify_packaged_app_recovery_engine() {
    run(async {
        let (fixture, root, device) = native_engine_recovery_paths();
        let build = cate_protocol::BuildInfo::default();
        let target = build.target;
        let pins = DeviceEnginePins::open(device, root.clone(), target.clone())
            .await
            .unwrap();
        let selected = pins.current().await.unwrap().unwrap();
        assert_eq!(Some(&selected), build.id.as_ref());
        let public_key = fs::read(fixture.join("app-recovery-engine.spki")).unwrap();
        let installed = InstalledEngine::open(&root, &public_key, &selected, &target).unwrap();
        assert_eq!(installed.release().manifest().build, selected);
    });
}

async fn automatic_update(
    workspace: &mut LocalSelectedWorkspace,
    host: &LocalWorkspaceHost,
    stages: &mut Vec<IdleUpdateProgress>,
) -> IdleUpdateResult {
    automatic_update_result(workspace, host, stages)
        .await
        .unwrap()
        .expect("a newer release was selected")
}

async fn automatic_update_result(
    workspace: &mut LocalSelectedWorkspace,
    host: &LocalWorkspaceHost,
    stages: &mut Vec<IdleUpdateProgress>,
) -> io::Result<Option<IdleUpdateResult>> {
    loop {
        match workspace.step(host).await.unwrap() {
            SelectedWorkspaceProgress::Connection(_) => {}
            SelectedWorkspaceProgress::HistoryRecorded(result) => {
                result.unwrap();
            }
            SelectedWorkspaceProgress::Updating(stage) => stages.push(stage),
            SelectedWorkspaceProgress::UpdateFinished(result) => {
                return result;
            }
        }
    }
}

fn cached_native_archive(
    fixture: &TestRun,
    key: &SigningKey,
    version: &cate_protocol::VersionInfo,
    embed_catalog: bool,
) -> (
    cate_foundation::EngineArchiveCache,
    cate_foundation::EngineFeedManifest,
    DesktopBundledEngineConfig,
) {
    use cate_foundation::{
        ENGINE_ARCHIVE_FILE, ENGINE_ARCHIVE_NOTICES, ENGINE_SKILL_CATALOG, EngineArchiveCache,
        EngineArchiveManifest, engine_archive_header, engine_archive_signing_message,
        package_engine_skills, sha256_hex, sha256_hex_digest, sha256_reader,
    };
    use std::fs;

    let build = version.build.as_ref().unwrap();
    let id = build.id.as_ref().unwrap();
    let packages = fixture.root().join("archives");
    let catalog = fixture.root().join("asset catalog");
    let package = packages.join(format!("{id}-{}", build.target));
    prepare_private_directory(&package).unwrap();

    let skill_path = "assets/skills/fixture/SKILL.md";
    let notice_path = "assets/licenses/fixture.txt";
    let skill = b"# Release archive fixture";
    let notice = b"MIT license fixture";
    for (name, data) in [
        (skill_path, skill.as_slice()),
        (notice_path, notice.as_slice()),
    ] {
        let path = catalog.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    fs::write(catalog.join("assets/manifest.json"), serde_json::to_vec(&serde_json::json!({
        "schema": 2, "pending": [], "assets": [{
            "path": skill_path, "sha256": sha256_hex(skill), "source": "https://fixture.invalid/skill",
            "license": "MIT", "license_file": notice_path, "license_sha256": sha256_hex(notice),
        }]
    })).unwrap()).unwrap();

    let engine = executable();
    let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("use cargo xtask test"));
    let (size, digest) = sha256_reader(fs::File::open(&engine).unwrap()).unwrap();
    let engine_sha256 = sha256_hex_digest(digest);
    let manifest = serde_json::to_vec(&EngineReleaseManifest {
        format: 1,
        build: id.clone(),
        version: version.product.clone(),
        target: build.target.clone(),
        compatibility: version.compatibility,
        binary_size: size,
        binary_sha256: engine_sha256.clone(),
    })
    .unwrap();
    let signature = key
        .sign(&engine_release_signing_message(&manifest).unwrap())
        .unwrap();
    let file = fs::File::create(package.join(ENGINE_ARCHIVE_FILE)).unwrap();
    // Stored blocks: unoptimized inflate of this large an unoptimized engine
    // would take most of a test's deadline.
    let encoder = flate2::GzBuilder::new()
        .mtime(0)
        .write(file, flate2::Compression::none());
    let mut tar = tar::Builder::new(encoder);
    for (name, path) in [("cate-engine", engine), ("cate", cli)] {
        let file = fs::File::open(path).unwrap();
        let header = engine_archive_header(name, file.metadata().unwrap().len(), 0o755).unwrap();
        tar.append(&header, file).unwrap();
    }
    let build_record = format!("{id}\n");
    for (name, bytes) in [
        ("BUILD", build_record.as_bytes()),
        ("manifest.json", manifest.as_slice()),
        ("manifest.sig", signature.as_slice()),
    ] {
        let header = engine_archive_header(name, bytes.len() as u64, 0o644).unwrap();
        tar.append(&header, bytes).unwrap();
    }
    let bundle = package_engine_skills(&catalog).unwrap();
    if embed_catalog {
        let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").unwrap());
        let (_, digest) = sha256_reader(fs::File::open(cli).unwrap()).unwrap();
        let notices = format!(
            "Cate dependency notices\nScope: engine\nTarget: {}\nProfile: dev\nBuild: {id}\nCargo.lock SHA-256: {}\nEngine SHA-256: {engine_sha256}\nCLI SHA-256: {}\n\n===== fixture 1.0.0 =====\n\n--- LICENSE ---\nFixture notice\n",
            build.target,
            "0".repeat(64),
            sha256_hex_digest(digest)
        );
        for (name, bytes) in [
            (ENGINE_ARCHIVE_NOTICES, notices.as_bytes()),
            (ENGINE_SKILL_CATALOG, bundle.catalog.as_slice()),
        ] {
            let header = engine_archive_header(name, bytes.len() as u64, 0o644).unwrap();
            tar.append(&header, bytes).unwrap();
        }
    }
    for (name, bytes) in bundle.files {
        let header = engine_archive_header(&name, bytes.len() as u64, 0o644).unwrap();
        tar.append(&header, bytes.as_slice()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    let (size, digest) =
        sha256_reader(fs::File::open(package.join(ENGINE_ARCHIVE_FILE)).unwrap()).unwrap();
    let manifest = serde_json::to_vec(&EngineArchiveManifest {
        format: if embed_catalog { 3 } else { 1 },
        artifact: "cate-engine-archive".into(),
        build: id.clone(),
        target: build.target.clone(),
        version: version.product.clone(),
        compatibility: version.compatibility,
        archive_size: size,
        archive_sha256: sha256_hex_digest(digest),
    })
    .unwrap();
    let signature = key
        .sign(&engine_archive_signing_message(&manifest).unwrap())
        .unwrap();
    let archive_manifest_sha256 = sha256_hex(&manifest);
    fs::write(package.join("archive.json"), manifest).unwrap();
    fs::write(package.join("archive.sig"), signature).unwrap();

    (
        EngineArchiveCache::new(packages, (!embed_catalog).then(|| catalog.clone())),
        cate_foundation::EngineFeedManifest {
            format: 1,
            channel: cate_foundation::EngineReleaseChannel::Stable,
            target: build.target.clone(),
            version: version.product.clone(),
            compatibility: version.compatibility,
            build: id.clone(),
            archive_manifest_sha256,
            archive_manifest_url: "https://fixture.invalid/archive.json".into(),
            archive_signature_url: "https://fixture.invalid/archive.sig".into(),
            archive_url: "https://fixture.invalid/cate-engine.tar.gz".into(),
        },
        DesktopBundledEngineConfig {
            archive: package,
            legacy_asset_root: (!embed_catalog).then_some(catalog),
            timeout: Duration::from_secs(15),
        },
    )
}

fn fixture_release_feed(
    fixture: &TestRun,
    public_key: [u8; 44],
) -> (EngineReleaseSource, EngineReleaseFeed, PathBuf) {
    let release = fixture.root().join("release feed");
    fs::create_dir(&release).unwrap();
    let curl = release.join("fixture curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
set -eu
for arg do url=$arg; done
case "$url" in
https://fixture.invalid/feed.json|https://fixture.invalid/feed.sig)
    exec /bin/cat "${0%/*}/${url##*/}"
    ;;
https://fixture.invalid/archive.json|https://fixture.invalid/archive.sig|https://fixture.invalid/cate-engine.tar.gz)
    exec /bin/cat "${0%/*}/assets/${url##*/}"
    ;;
*) exit 2 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let feed = EngineReleaseFeed {
        channel: EngineReleaseChannel::Stable,
        manifest_url: "https://fixture.invalid/feed.json".into(),
        signature_url: "https://fixture.invalid/feed.sig".into(),
    };
    let source = EngineReleaseSource {
        curl,
        staging_directory: fixture.root().join("binary staging"),
        public_key,
    };
    (source, feed, release)
}

fn publish_fixture_feed(directory: &Path, signer: &SigningKey, entry: &EngineFeedManifest) {
    let bytes = serde_json::to_vec(entry).unwrap();
    let signature = signer
        .sign(&engine_feed_signing_message(&bytes).unwrap())
        .unwrap();
    fs::write(directory.join("feed.json"), bytes).unwrap();
    fs::write(directory.join("feed.sig"), signature).unwrap();
}

#[test]
fn selected_workspace_automatically_updates_only_an_older_sole_connection() {
    // Packing the unoptimized fixture engine takes longer than the workspace
    // needs. The deadline covers the workspace only.
    let (fixture, paths) = fixture();
    let root = fixture.root().join("engines");
    let (signer, _) = SigningKey::generate().unwrap();
    let previous = install_update_source_with_signer(&root, &signer);
    let key = *signer.public_key();
    let expected = cate_protocol::VersionInfo::default();
    let target = expected.build.as_ref().unwrap().target.clone();
    let (cache, mut candidate, archive) =
        cached_native_archive(&fixture, &signer, &expected, false);
    let build = candidate.build.clone();
    let (source, feed, release) = fixture_release_feed(&fixture, key);
    let assets = release.join("assets");
    fs::rename(&archive.archive, &assets).unwrap();
    run(Box::pin(async {
        let publish_feed =
            |entry: &EngineFeedManifest| publish_fixture_feed(&release, &signer, entry);
        let device = fixture.root().join("device");
        let pins = DeviceEnginePins::initialize(device.clone(), root.clone(), target.clone())
            .await
            .unwrap();
        assert!(
            pins.select_current(&InstalledEngineVerifier::new(), &previous)
                .await
                .unwrap()
        );
        let idle = Duration::from_secs(1);
        let host = Jobs(LocalWorkspaceHost::new());
        let mut initial = host.0.reserve(&paths).unwrap();
        let mut observer = Box::new(
            Box::pin(initial.open(
                &previous,
                fixture.root().join("observer"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![154],
                    name: "update observer".into(),
                    features: vec![],
                },
                idle,
            ))
            .await
            .unwrap(),
        );
        drop(initial);
        live(&mut observer).await;
        let running = observer.session().peer_version().unwrap().clone();
        let deadline = || tokio::time::Instant::now() + Duration::from_secs(15);
        publish_feed(&candidate);
        fs::write(release.join("feed.sig"), [0u8; 64]).unwrap();
        assert!(
            pins.select_from_feed(&source, &feed, &cache, deadline())
                .await
                .is_err()
        );
        candidate.channel = EngineReleaseChannel::Beta;
        publish_feed(&candidate);
        assert!(
            pins.select_from_feed(&source, &feed, &cache, deadline())
                .await
                .is_err()
        );
        candidate.channel = EngineReleaseChannel::Stable;
        let archive_digest =
            std::mem::replace(&mut candidate.archive_manifest_sha256, "0".repeat(64));
        publish_feed(&candidate);
        assert!(
            pins.select_from_feed(&source, &feed, &cache, deadline())
                .await
                .is_err()
        );
        let previous_build = &previous.release().manifest().build;
        assert_eq!(pins.current().await.unwrap().as_ref(), Some(previous_build));
        assert!(!root.join(&build).exists());

        candidate.archive_manifest_sha256 = archive_digest;
        publish_feed(&candidate);
        let payload = assets.join(cate_foundation::ENGINE_ARCHIVE_FILE);
        let complete = assets.join("complete.tar.gz");
        fs::rename(&payload, &complete).unwrap();
        {
            use std::io::Read;
            let mut prefix = [0; 4096];
            fs::File::open(&complete)
                .unwrap()
                .read_exact(&mut prefix)
                .unwrap();
            fs::write(&payload, prefix).unwrap();
        }
        let failure = pins
            .select_from_feed(&source, &feed, &cache, deadline())
            .await
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::InvalidData, "{failure}");
        assert!(failure.to_string().contains("download length"), "{failure}");
        assert!(!root.join(&build).exists());
        assert!(
            fs::read_dir(archive.archive.parent().unwrap())
                .unwrap()
                .next()
                .is_none()
        );
        assert_eq!(pins.current().await.unwrap().as_ref(), Some(previous_build));
        let reopened = DeviceEnginePins::open(device.clone(), root.clone(), target.clone())
            .await
            .unwrap();
        assert_eq!(
            reopened.current().await.unwrap().as_ref(),
            Some(previous_build)
        );
        let recovered = InstalledEngine::open(&root, &key, previous_build, &target).unwrap();
        InstalledEngineVerifier::new()
            .verify(&recovered)
            .await
            .unwrap();
        assert_eq!(observer.session().peer_version(), Some(&running));

        fs::rename(complete, payload).unwrap();
        assert!(
            pins.select_from_feed(&source, &feed, &cache, deadline())
                .await
                .unwrap()
        );
        assert!(root.join(&build).join("cate").is_file());
        assert!(root.join(&build).join("skills/fixture/SKILL.md").is_file());
        let pins = DeviceEnginePins::open(device, root, target).await.unwrap();
        candidate.version = "0.0.0".into();
        candidate.build = "stale-fixture".into();
        publish_feed(&candidate);
        assert!(
            !pins
                .select_from_feed(&source, &feed, &cache, deadline())
                .await
                .unwrap()
        );
        assert_eq!(
            pins.current().await.unwrap().as_deref(),
            Some(build.as_str())
        );
        assert_eq!(observer.session().peer_version(), Some(&running));
        assert_ne!(running, expected);
        let lookups = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let selection_lookups = lookups.clone();
        let first_lookup = std::sync::Arc::new(tokio::sync::Notify::new());
        let selection_gate = first_lookup.clone();
        let mut workspace = Box::new(
            Box::pin(host.0.open_selected(
                &paths,
                move || {
                    let first =
                        selection_lookups.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0;
                    let gate = selection_gate.clone();
                    let pins = pins.clone();
                    async move {
                        if first {
                            gate.notified().await;
                        }
                        Ok(pins)
                    }
                },
                key,
                fixture.root().join("client"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![155],
                    name: "automatic update".into(),
                    features: vec![],
                },
                idle,
            ))
            .await
            .unwrap(),
        );
        assert_eq!(lookups.load(std::sync::atomic::Ordering::Relaxed), 0);
        live(workspace.client_mut().unwrap()).await;
        let epoch = workspace
            .client()
            .unwrap()
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        let mut stages = Vec::new();
        assert!(
            timeout(Duration::from_millis(10), Box::pin(workspace.step(&host.0)))
                .await
                .is_err()
        );
        assert_eq!(lookups.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(workspace.client().is_none());
        first_lookup.notify_one();
        assert_eq!(
            Box::pin(automatic_update(&mut workspace, &host.0, &mut stages)).await,
            IdleUpdateResult::Shared
        );
        assert_eq!(stages, [IdleUpdateProgress::Checking]);
        assert_eq!(lookups.load(std::sync::atomic::Ordering::Relaxed), 1);
        observer.stop();
        observer.persist().await.unwrap();
        drop(observer);
        // The shared refusal keeps this connection usable and is attempted
        // once for it. A fresh connection can attempt the upgrade again.
        workspace
            .client_mut()
            .unwrap()
            .refresh_terminal_sessions()
            .unwrap();
        assert!(matches!(
            workspace.step(&host.0).await.unwrap(),
            SelectedWorkspaceProgress::Connection(_)
        ));
        workspace.client_mut().unwrap().retry().unwrap();
        live(workspace.client_mut().unwrap()).await;
        stages.clear();
        assert_eq!(
            Box::pin(automatic_update(&mut workspace, &host.0, &mut stages)).await,
            IdleUpdateResult::Updated
        );
        assert_eq!(
            stages,
            [
                IdleUpdateProgress::Checking,
                IdleUpdateProgress::Verifying,
                IdleUpdateProgress::Stopping,
                IdleUpdateProgress::Launching,
                IdleUpdateProgress::Synchronizing,
            ]
        );
        workspace
            .client_mut()
            .unwrap()
            .refresh_terminal_sessions()
            .unwrap();
        assert!(matches!(
            workspace.step(&host.0).await.unwrap(),
            SelectedWorkspaceProgress::Connection(_)
        ));
        assert_eq!(lookups.load(std::sync::atomic::Ordering::Relaxed), 2);
        let client = workspace.client_mut().unwrap();
        let session = client.session();
        assert_eq!(
            session.peer_version(),
            Some(&cate_protocol::VersionInfo::default())
        );
        assert_ne!(
            session.core().projection().unwrap().confirmed().epoch,
            epoch
        );
        client.stop();
        client.persist().await.unwrap();
        timeout(Duration::from_secs(5), async {
            while host.0.tracked_jobs().unwrap() != 0 {
                for event in host.0.step().await.unwrap() {
                    assert!(
                        matches!(event, RuntimeJobEvent::Exited { status, .. } if status.success())
                    );
                }
            }
        })
        .await
        .unwrap();
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn desktop_device_reuses_identity_and_composes_feed_updates_and_offline_startup() {
    // Packing the unoptimized fixture engine takes longer than the workspace
    // needs. The deadline covers the workspace only.
    let (fixture, paths) = fixture();
    let root = fixture.root().join("engines");
    let previous = install_update_source(&root);
    let (signer, _) = SigningKey::generate().unwrap();
    let key = *signer.public_key();
    let expected = cate_protocol::VersionInfo::default();
    let (cache, entry, _) = cached_native_archive(&fixture, &signer, &expected, false);
    let (source, feed, release) = fixture_release_feed(&fixture, key);
    run(Box::pin(async {
        let idle = Duration::from_secs(1);
        let config = |feed| DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root.clone(),
            release_key: key,
            client_name: "feed workspace".into(),
            client_features: vec![],
            idle_grace: idle,
            feed,
            bundled_engine: None,
        };
        let mut desktop = DesktopDevice::open(config(Some(DesktopFeedConfig {
            endpoints: feed,
            curl: source.curl,
            staging_directory: source.staging_directory,
            cache,
            interval: Duration::from_millis(200),
            timeout: Duration::from_secs(15),
        })))
        .await
        .unwrap();
        let id = desktop.local().identity().client_id().clone();
        let (local, poller) = desktop.owners();
        let poller = poller.unwrap();
        let host = local.host();
        let pins = local.engine_pins();

        let initial = Jobs(LocalWorkspaceHost::new());
        let mut startup = initial.0.reserve(&paths).unwrap();
        let mut existing = Box::new(
            Box::pin(startup.open(
                &previous,
                fixture.root().join("initial"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![156],
                    name: "initial client".into(),
                    features: vec![],
                },
                idle,
            ))
            .await
            .unwrap(),
        );
        drop(startup);
        live(&mut existing).await;
        let mut workspace = Box::new(Box::pin(local.open(paths.workspace())).await.unwrap());
        assert!(local.history().list().await.unwrap().recent.is_empty());
        assert!(finish_open_history(&mut workspace, host).await);
        existing.stop();
        existing.persist().await.unwrap();
        drop(existing);

        let original = workspace
            .client()
            .unwrap()
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        workspace
            .client_mut()
            .unwrap()
            .refresh_terminal_sessions()
            .unwrap();
        assert!(matches!(
            Box::pin(workspace.step(host)).await.unwrap(),
            SelectedWorkspaceProgress::Connection(_)
        ));
        assert!(poller.step().await.is_err());
        assert!(
            timeout(Duration::from_millis(10), poller.step())
                .await
                .is_err()
        );
        assert_eq!(pins.current().await.unwrap(), None);
        publish_fixture_feed(&release, &signer, &entry);

        let mut stages = Vec::new();
        let (selected, upgraded) = tokio::join!(
            poller.step(),
            Box::pin(automatic_update(&mut workspace, host, &mut stages)),
        );
        assert!(selected.unwrap());
        assert_eq!(upgraded, IdleUpdateResult::Updated);
        assert_eq!(stages.last(), Some(&IdleUpdateProgress::Synchronizing));
        assert_eq!(
            pins.current().await.unwrap().as_deref(),
            Some(entry.build.as_str())
        );
        let client = workspace.client_mut().unwrap();
        assert_eq!(client.session().peer_version(), Some(&expected));
        assert_ne!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            original
        );

        assert!(!poller.step().await.unwrap());
        client.refresh_terminal_sessions().unwrap();
        assert!(matches!(
            workspace.step(host).await.unwrap(),
            SelectedWorkspaceProgress::Connection(_)
        ));
        let client = workspace.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(workspace);

        let recovery = paths
            .data_root()
            .join("device/documents")
            .join(paths.runtime_id())
            .join("document-recovery.json");
        let checkpoint: serde_json::Value =
            serde_json::from_slice(&fs::read(recovery).unwrap()).unwrap();
        assert_eq!(checkpoint["client"], serde_json::to_value(&id).unwrap());
        fs::remove_file(release.join("feed.sig")).unwrap();

        let second = fixture.root().join("second project");
        fs::create_dir(&second).unwrap();
        let mut offline = Box::new(Box::pin(local.open(&second)).await.unwrap());
        let client = offline.client_mut().unwrap();
        live(client).await;
        assert_eq!(client.session().peer_version(), Some(&expected));
        client.leave().await;
        client.persist().await.unwrap();
        drop(offline);

        app_leaves(local);
        wait_for_runtime_reaping(host).await;
        wait_for_runtime_reaping(&initial.0).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
        assert!(desktop.owners().1.is_none());
        let mut reopened = DesktopDevice::open(config(None)).await.unwrap();
        assert_eq!(reopened.local().identity().client_id(), &id);
        assert_eq!(
            reopened
                .local()
                .engine_pins()
                .current()
                .await
                .unwrap()
                .as_deref(),
            Some(entry.build.as_str())
        );
        assert!(reopened.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn an_updated_desktop_starts_its_own_engine_instead_of_the_one_an_older_app_installed() {
    let (fixture, paths) = fixture();
    let (signer, _) = SigningKey::generate().unwrap();
    let (stranger, _) = SigningKey::generate().unwrap();
    let expected = cate_protocol::VersionInfo::default();
    let (_, entry, bundled) = cached_native_archive(&fixture, &signer, &expected, true);
    let source = executable();
    let earlier = cate_protocol::COMPATIBILITY_VERSION - 1;
    run(Box::pin(async {
        for (name, key, compatibility) in [
            ("other-key", &stranger, expected.compatibility),
            ("older-app", &signer, earlier),
        ] {
            let root = fixture.root().join(name).join("engines");
            fs::create_dir(root.parent().unwrap()).unwrap();
            let old = install_with_signer(&root, &source, key, |manifest| {
                manifest.build = name.into();
                manifest.compatibility = compatibility;
            });
            let data = root.with_file_name("data");
            let config = || DesktopDeviceConfig {
                data_root: data.clone(),
                engine_root: root.clone(),
                release_key: *signer.public_key(),
                client_name: "updated app".into(),
                client_features: vec![],
                idle_grace: Duration::from_secs(1),
                feed: None,
                bundled_engine: Some(bundled.clone()),
            };
            let mut before = DesktopDevice::open(config()).await.unwrap();
            assert!(before.finish_exit().await.unwrap().is_empty());
            drop(before);
            let pins = data.join("device/engine-pins.json");
            let mut state: serde_json::Value =
                serde_json::from_slice(&fs::read(&pins).unwrap()).unwrap();
            state["current"] = name.into();
            fs::write(&pins, serde_json::to_vec(&state).unwrap()).unwrap();

            let mut desktop = DesktopDevice::open(config()).await.unwrap();
            let local = desktop.local();
            let mut workspace = Box::pin(local.open(paths.workspace())).await.unwrap();
            let client = workspace.client_mut().unwrap();
            live(client).await;
            assert_eq!(client.session().peer_version(), Some(&expected));
            client.leave().await;
            client.persist().await.unwrap();
            drop(workspace);
            assert_eq!(
                local.engine_pins().current().await.unwrap().as_deref(),
                Some(entry.build.as_str())
            );
            // A runtime of the older app may still run from it.
            assert!(old.verified_executable().is_ok());
            app_leaves(local);
            wait_for_runtime_reaping(local.host()).await;
            assert!(desktop.finish_exit().await.unwrap().is_empty());
        }
    }));
}

#[test]
fn fresh_desktop_cold_starts_from_its_bundled_archive_and_keeps_the_saved_release() {
    let (fixture, paths) = fixture();
    let root = fixture.root().join("engines");
    prepare_private_directory(&root).unwrap();
    let (signer, _) = SigningKey::generate().unwrap();
    let expected = cate_protocol::VersionInfo::default();
    let (_, entry, bundled) = cached_native_archive(&fixture, &signer, &expected, true);
    run(Box::pin(async {
        let signature = bundled.archive.join("archive.sig");
        let valid_signature = fs::read(&signature).unwrap();
        fs::write(&signature, [0u8; 64]).unwrap();
        let config = || DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root.clone(),
            release_key: *signer.public_key(),
            client_name: "bundled startup".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: Some(bundled.clone()),
        };
        let mut desktop = DesktopDevice::open(config()).await.unwrap();
        let local = desktop.local();
        assert_eq!(local.engine_pins().current().await.unwrap(), None);
        let failure = Box::pin(local.open(paths.workspace())).await;
        assert!(matches!(
            failure,
            Err(DocumentTransportError::Io(error)) if error.to_string().contains("signature verification failed")
        ));
        assert_eq!(local.engine_pins().current().await.unwrap(), None);
        assert!(!root.join(&entry.build).exists());
        assert!(!paths.socket().exists());
        assert!(!paths.data_root().join("device/documents").exists());
        let history = local.history();
        let window = std::num::NonZeroU64::new(1).unwrap();
        let mut navigation = Box::pin(local.navigation()).await.unwrap();
        navigation.open_window(window, None).unwrap();
        assert!(navigation.active_workspace(window).is_none());
        assert!(history.list().await.unwrap().recent.is_empty());

        fs::write(&signature, valid_signature).unwrap();
        let second = fixture.root().join("another project");
        fs::create_dir(&second).unwrap();
        let (first, other) = tokio::join!(
            Box::pin(local.open(paths.workspace())),
            Box::pin(local.open(&second)),
        );
        assert!(history.list().await.unwrap().recent.is_empty());
        for workspace in [first, other] {
            let mut workspace = workspace.unwrap();
            assert!(finish_open_history(&mut workspace, local.host()).await);
            let client = workspace.client_mut().unwrap();
            assert_eq!(client.session().peer_version(), Some(&expected));
            client.leave().await;
            client.persist().await.unwrap();
        }
        let first_path = paths.workspace().to_owned();
        let first_entry = DesktopWorkspace::Local(first_path.clone());
        let second_entry = DesktopWorkspace::Local(second.canonicalize().unwrap());
        navigation.step().await.unwrap();
        assert_eq!(navigation.active_workspace(window), Some(&first_entry));
        let request = navigation.request_scope(window).unwrap();
        let initial_order = history.list().await.unwrap();
        assert_eq!(
            initial_order.sidebar,
            [first_entry.clone(), second_entry.clone()]
        );
        assert_eq!(
            initial_order.recent,
            [second_entry.clone(), first_entry.clone()]
        );
        assert!(
            history
                .reorder(&[second_entry.clone(), first_entry.clone()])
                .await
                .unwrap()
        );
        assert!(history.close(&first_entry).await.unwrap());
        assert!(!request.is_active());
        assert_eq!(navigation.active_workspace(window), Some(&second_entry));
        let stale = history.reorder(&initial_order.sidebar).await.unwrap_err();
        assert_eq!(stale.kind(), io::ErrorKind::InvalidInput);
        assert!(history.restore(&first_entry).await.unwrap());
        assert_eq!(
            local.engine_pins().current().await.unwrap().as_deref(),
            Some(entry.build.as_str())
        );
        assert!(root.join(&entry.build).join("cate").is_file());
        assert!(
            root.join(&entry.build)
                .join("skills/fixture/SKILL.md")
                .is_file()
        );
        app_leaves(local);
        wait_for_runtime_reaping(local.host()).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());

        fs::remove_file(&signature).unwrap();
        let mut reopened = DesktopDevice::open(config()).await.unwrap();
        let restored = reopened.local().history().list().await.unwrap();
        assert_eq!(
            restored.sidebar,
            [second_entry.clone(), first_entry.clone()]
        );
        assert_eq!(restored.recent, [second_entry.clone(), first_entry.clone()]);
        let alias = fixture.root().join("workspace alias");
        symlink(&first_path, &alias).unwrap();
        let mut workspace = Box::pin(reopened.local().open(&alias)).await.unwrap();
        assert!(finish_open_history(&mut workspace, reopened.local().host()).await);
        let client = workspace.client_mut().unwrap();
        assert_eq!(client.session().peer_version(), Some(&expected));
        client.leave().await;
        client.persist().await.unwrap();
        drop(workspace);
        app_leaves(reopened.local());
        wait_for_runtime_reaping(reopened.local().host()).await;
        let workspaces = reopened.workspaces();
        let history = workspaces.history();
        let visited = history.list().await.unwrap();
        assert_eq!(visited.sidebar, [second_entry.clone(), first_entry.clone()]);
        assert_eq!(visited.recent, [first_entry.clone(), second_entry.clone()]);
        let deadline = || tokio::time::Instant::now() + Duration::from_secs(15);
        let second_path = second.canonicalize().unwrap();
        fs::rename(&second_path, fixture.root().join("moved project")).unwrap();
        symlink(&first_path, &second_path).unwrap();
        let retargeted = Box::pin(workspaces.open_saved(&second_entry, None, deadline())).await;
        assert!(
            matches!(retargeted, Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
        );
        assert_eq!(history.list().await.unwrap(), visited);
        assert!(history.close(&first_entry).await.unwrap());
        let saved = Box::pin(workspaces.open_saved(&first_entry, None, deadline()))
            .await
            .unwrap();
        let DesktopWorkspaceConnection::Local(mut workspace) = saved else {
            panic!("local entry opened as a machine workspace");
        };
        assert_eq!(
            history.list().await.unwrap().sidebar,
            std::slice::from_ref(&second_entry)
        );
        assert!(finish_open_history(&mut workspace, workspaces.host()).await);
        let client = workspace.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(workspace);
        app_leaves(workspaces);
        wait_for_runtime_reaping(workspaces.host()).await;
        assert!(history.forget(&second_entry).await.unwrap());
        assert!(!history.restore(&second_entry).await.unwrap());
        let forgotten = Box::pin(workspaces.open_saved(&second_entry, None, deadline())).await;
        assert!(
            matches!(forgotten, Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
        );
        assert_eq!(
            history.list().await.unwrap().recent,
            std::slice::from_ref(&first_entry)
        );

        let history_file = paths
            .data_root()
            .join("device/local-workspace-history.json");
        let corrupted = b"{invalid history}";
        fs::write(&history_file, corrupted).unwrap();
        assert!(history.list().await.is_err());
        assert_eq!(fs::read(history_file).unwrap(), corrupted);
        assert!(reopened.finish_exit().await.unwrap().is_empty());
        let closed = Box::pin(
            reopened
                .workspaces()
                .open_saved(&first_entry, None, deadline()),
        )
        .await;
        assert!(
            matches!(closed, Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe)
        );
    }));
}

/// A data folder another release wrote: its engine is selected and its
/// workspace is saved. This app selects its own engine and opens it.
#[test]
fn a_data_folder_of_an_older_release_moves_to_the_bundled_engine() {
    let (fixture, paths) = fixture();
    let root = fixture.root().join("engines");
    let (signer, _) = SigningKey::generate().unwrap();
    let older = install_update_source_with_signer(&root, &signer);
    let expected = cate_protocol::VersionInfo::default();
    let (_, entry, bundled) = cached_native_archive(&fixture, &signer, &expected, true);
    run(Box::pin(async {
        let config = |bundled_engine| DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root.clone(),
            release_key: *signer.public_key(),
            client_name: "release change".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine,
        };
        let workspace = DesktopWorkspace::Local(paths.workspace().to_owned());
        for bundled_engine in [None, Some(bundled.clone())] {
            let fresh = bundled_engine.is_some();
            let mut desktop = DesktopDevice::open(config(bundled_engine)).await.unwrap();
            let local = desktop.local();
            if !fresh {
                local
                    .engine_pins()
                    .select_current(&InstalledEngineVerifier::new(), &older)
                    .await
                    .unwrap();
            }
            let mut opened = Box::pin(local.open(paths.workspace())).await.unwrap();
            finish_open_history(&mut opened, local.host()).await;
            let client = opened.client_mut().unwrap();
            let engine = client.session().peer_version().unwrap().product.clone();
            let selected = local.engine_pins().current().await.unwrap().unwrap();
            if fresh {
                assert_eq!(engine, expected.product);
                assert_eq!(selected, entry.build);
            } else {
                assert_eq!(selected, older.release().manifest().build);
                assert_eq!(engine, older.release().manifest().version);
            }
            client.leave().await;
            client.persist().await.unwrap();
            drop(opened);
            assert_eq!(
                local.history().list().await.unwrap().sidebar,
                std::slice::from_ref(&workspace)
            );
            app_leaves(local);
            wait_for_runtime_reaping(local.host()).await;
            assert!(desktop.finish_exit().await.unwrap().is_empty());
        }
    }));
}

#[test]
fn saved_open_withdraws_when_the_workspace_is_forgotten_during_startup() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "saved workspace fixture".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut initial = Box::pin(workspaces.open(paths.workspace())).await.unwrap();
        assert!(finish_open_history(&mut initial, host).await);
        let client = initial.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(initial);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;

        let history = workspaces.history();
        let entry = DesktopWorkspace::Local(paths.workspace().to_owned());
        let window = std::num::NonZeroU64::new(1).unwrap();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        navigation.open_window(window, Some(&entry)).unwrap();
        let open = navigation.begin_workspace_open(window).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut pending = Box::pin(open.open_saved(workspaces, &entry, None, deadline))
            .await
            .unwrap();
        assert!(history.close(&entry).await.unwrap());
        assert!(history.forget(&entry).await.unwrap());
        loop {
            if let Some(prompt) = pending.trust_prompt() {
                pending.answer_trust(prompt, false).unwrap();
            }
            match Box::pin(pending.step(host)).await.unwrap() {
                Some(SelectedWorkspaceProgress::HistoryRecorded(Err(error))) => {
                    assert_eq!(error.kind(), io::ErrorKind::NotFound);
                    break;
                }
                Some(SelectedWorkspaceProgress::Connection(_)) => {}
                event => panic!("unexpected forgotten-workspace event: {event:?}"),
            }
        }
        assert!(pending.take_connection().is_none());
        let forgotten = history.list().await.unwrap();
        assert!(forgotten.recent.is_empty() && forgotten.sidebar.is_empty());
        drop(pending);
        workspaces
            .running_here()
            .stop(cate_desktop::RunningAt::Here(paths.workspace()))
            .await
            .unwrap();
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

async fn finish_open_history(
    workspace: &mut LocalSelectedWorkspace,
    host: &LocalWorkspaceHost,
) -> bool {
    loop {
        decline_fixture_trust(workspace.client_mut().unwrap());
        match workspace.step(host).await.unwrap() {
            SelectedWorkspaceProgress::HistoryRecorded(result) => return result.unwrap(),
            SelectedWorkspaceProgress::Connection(_) => {}
            event => panic!("unexpected workspace event before history: {event:?}"),
        }
    }
}

/// The app's own list is connected to this computer for as long as the app
/// runs, which holds the daemon there. It stops following, as at quitting, so
/// what is left to wait for is the daemon ending.
fn app_leaves(workspaces: &cate_desktop::DesktopWorkspaces) {
    workspaces.computers().close();
}

async fn wait_for_runtime_reaping(host: &LocalWorkspaceHost) {
    timeout(Duration::from_secs(15), async {
        while host.tracked_jobs().unwrap() != 0 {
            let events = host.step().await.unwrap();
            assert!(events.into_iter().all(|event| matches!(
                event, RuntimeJobEvent::Exited { status, .. } if status.success()
            )));
        }
    })
    .await
    .unwrap();
}

#[test]
fn nested_workspace_open_reports_the_active_root_without_launching() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let nested = paths.workspace().join("nested workspace");
        fs::create_dir(&nested).unwrap();
        let nested_paths =
            WorkspacePaths::new(&nested, &DataPaths::new(paths.data_root()).unwrap()).unwrap();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "workspace overlap fixture".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut parent = Box::pin(workspaces.open(paths.workspace())).await.unwrap();
        assert!(finish_open_history(&mut parent, host).await);
        let failure = Box::pin(workspaces.open(&nested)).await;
        let Err(DocumentTransportError::WorkspaceOverlap(overlap)) = failure else {
            panic!("nested workspace did not report a typed overlap");
        };
        assert_eq!(overlap.requested, nested_paths.workspace());
        assert_eq!(overlap.active, paths.workspace());
        assert!(!nested_paths.directory().exists());
        assert!(
            !paths
                .data_root()
                .join("device/documents")
                .join(nested_paths.runtime_id())
                .exists()
        );
        assert_eq!(host.tracked_jobs().unwrap(), 1);
        assert_eq!(
            workspaces.history().list().await.unwrap().sidebar,
            [DesktopWorkspace::Local(paths.workspace().to_owned())]
        );

        let client = parent.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(parent);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;

        let mut child = Box::pin(workspaces.open(&nested)).await.unwrap();
        assert!(finish_open_history(&mut child, host).await);
        assert!(!nested_paths.socket().exists());
        let enclosing = Box::pin(workspaces.open(paths.workspace())).await;
        let Err(DocumentTransportError::WorkspaceOverlap(overlap)) = enclosing else {
            panic!("an enclosing workspace must report the attached child");
        };
        assert_eq!(overlap.requested, paths.workspace());
        assert_eq!(overlap.active, nested_paths.workspace());
        assert!(!paths.socket().exists());
        assert_eq!(host.tracked_jobs().unwrap(), 1);
        assert!(
            workspaces
                .history()
                .close(&DesktopWorkspace::Local(paths.workspace().to_owned()))
                .await
                .unwrap()
        );
        assert_eq!(
            workspaces.history().list().await.unwrap().sidebar,
            [DesktopWorkspace::Local(nested_paths.workspace().to_owned())]
        );
        assert!(!nested_paths.socket().exists());
        let client = child.client_mut().unwrap();
        client.leave().await;
        client.persist().await.unwrap();
        drop(child);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn first_open_trust_belongs_to_the_current_window_operation() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "first-open trust fixture".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = std::num::NonZeroU64::new(1).unwrap();
        navigation.open_window(window, None).unwrap();
        assert!(navigation.active_workspace(window).is_none());

        let first = navigation.begin_workspace_open(window).unwrap();
        let mut opening = Box::pin(first.open_local(workspaces, paths.workspace()))
            .await
            .unwrap();
        let mut stale = Box::pin(next_first_open_trust(&mut opening, host)).await;
        let entry = DesktopWorkspace::Local(paths.workspace().to_owned());
        assert_eq!(stale.workspace(), &entry);
        assert!(
            workspaces
                .history()
                .list()
                .await
                .unwrap()
                .sidebar
                .is_empty()
        );
        assert!(opening.take_connection().is_none());

        let second = navigation.begin_workspace_open(window).unwrap();
        timeout(Duration::from_secs(1), stale.withdrawn())
            .await
            .unwrap();
        assert!(Box::pin(opening.step(host)).await.unwrap().is_none());
        assert!(workspaces.history().list().await.unwrap().recent.is_empty());

        let mut opening = Box::pin(second.open_local(workspaces, paths.workspace()))
            .await
            .unwrap();
        let fresh = Box::pin(next_first_open_trust(&mut opening, host)).await;
        assert!(
            matches!(opening.answer_trust(stale, true), Err(error) if error.kind() == io::ErrorKind::Interrupted)
        );
        let duplicate = opening.trust_prompt().unwrap();
        opening.answer_trust(fresh, false).unwrap();
        assert!(opening.answer_trust(duplicate, true).is_err());
        loop {
            if let Some(SelectedWorkspaceProgress::HistoryRecorded(result)) =
                Box::pin(opening.step(host)).await.unwrap()
            {
                assert!(result.unwrap());
                break;
            }
        }
        let mut connection = opening.take_connection().unwrap();
        let client = connection.client_mut().unwrap();
        assert!(matches!(client.state(), ReconnectState::Live { .. }));
        assert_eq!(
            client.session().trust().unwrap().state(),
            cate_client::TrustState::Untrusted
        );
        assert_eq!(navigation.active_workspace(window), Some(&entry));
        client.leave().await;
        client.persist().await.unwrap();
        drop(connection);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn a_runtime_trust_storage_error_surfaces_a_failed_decision_and_withholds_admission() {
    use cate_client::{TrustConnectionIssue, TrustDecisionFailure, TrustState};
    use cate_protocol::RpcErrorCode;

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let installed = install_fixture(&fixture.root().join("engines"), &executable());
        let host = Jobs(LocalWorkspaceHost::new());
        let mut job = host.0.reserve(&paths).unwrap();
        let mut client = Box::new(
            Box::pin(job.open(
                &installed,
                fixture.root().join("trust-recovery"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![66],
                    name: "private trust storage failure".into(),
                    features: vec![],
                },
                Duration::from_secs(1),
            ))
            .await
            .unwrap(),
        );
        drop(job);
        client.enable_trust().unwrap();
        while client.session().core().state() != cate_client::DocumentConnectionState::Live
            || !client
                .session()
                .trust()
                .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
        {
            Box::pin(client.step()).await.unwrap();
        }
        assert!(matches!(
            client.state(),
            ReconnectState::Synchronizing { .. }
        ));

        let trust_record = paths.directory().join("trust.json");
        fs::create_dir(&trust_record).unwrap();
        client.decide_trust(true).unwrap();
        let mut outcome = None;
        let outcome = loop {
            outcome = outcome.or_else(|| client.take_trust_result());
            let state = client.session().trust().unwrap().state();
            if state == TrustState::Blocked
                && let Some(outcome) = outcome
            {
                break outcome;
            }
            Box::pin(client.step()).await.unwrap();
        };
        assert!(outcome.requested);
        let Err(TrustDecisionFailure::Remote(error)) = outcome.result else {
            panic!("the trust owner should report a remote storage failure");
        };
        assert_eq!(error.code, RpcErrorCode::Internal);
        assert!(matches!(
            error.message.as_str(),
            "trust storage blocked" | "trust authority unavailable"
        ));
        assert!(matches!(
            client.state(),
            ReconnectState::Synchronizing { .. }
        ));
        assert!(trust_record.is_dir());
        fs::remove_dir(trust_record).unwrap();
        assert!(matches!(
            client.decide_trust(true),
            Err(TrustConnectionIssue::NotReady)
        ));

        client.leave().await;
        client.persist().await.unwrap();
        drop(client);
        wait_for_runtime_reaping(&host.0).await;
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}

async fn next_first_open_trust(
    opening: &mut DesktopOpeningWorkspace,
    host: &LocalWorkspaceHost,
) -> DesktopTrustPrompt {
    loop {
        if let Some(prompt) = opening.trust_prompt() {
            return prompt;
        }
        assert!(matches!(
            Box::pin(opening.step(host)).await.unwrap(),
            Some(SelectedWorkspaceProgress::Connection(_))
        ));
    }
}

#[test]
fn deliberate_runtime_stop_requires_a_current_window_and_respects_shared_decline() {
    use cate_protocol::runtime_rpc::{Readiness, UpdateOutcome};

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let idle = Duration::from_secs(1);
        let configuration = || DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root.clone(),
            release_key: key,
            client_name: "deliberate stop fixture".into(),
            client_features: vec![],
            idle_grace: idle,
            feed: None,
            bundled_engine: None,
        };
        let mut desktop = DesktopDevice::open(configuration()).await.unwrap();
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut workspace = DesktopWorkspaceConnection::Local(Box::new(
            Box::pin(workspaces.open(paths.workspace())).await.unwrap(),
        ));
        assert!(finish_open_history(local_driver(&mut workspace), host).await);
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = std::num::NonZeroU64::new(1).unwrap();
        navigation.open_window(window, None).unwrap();

        // Another device, on the same workspace of the computer's daemon.
        let mut observer = LocalReconnectSession::new(
            cate_desktop::LocalDocumentSession::new(cate_model::ClientId::new("observer").unwrap()),
            cate_transport::LocalAddress::workspace_of_machine(
                cate_foundation::prepare_machine_socket(paths.data_root()).unwrap(),
                paths.runtime_id().to_owned(),
            ),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![197],
                name: "stop observer".into(),
                features: vec![],
            },
        );
        live(&mut observer).await;
        let shared = Box::pin(workspace.request_runtime_stop(&mut navigation, window))
            .await
            .unwrap();
        assert_eq!(shared.readiness(), Readiness::Shared);
        assert_eq!(shared.clients(), 2);
        assert!(!shared.busy());
        assert_eq!(
            Box::pin(workspace.answer_runtime_stop(shared, false))
                .await
                .unwrap(),
            None
        );
        assert!(matches!(
            workspace.client().unwrap().state(),
            ReconnectState::Live { .. }
        ));
        assert!(!paths.socket().exists());
        // The observer drops its connection and dials again below.
        observer.retry().unwrap();

        let mut stale = timeout(Duration::from_secs(5), async {
            loop {
                let prompt = Box::pin(workspace.request_runtime_stop(&mut navigation, window))
                    .await
                    .unwrap();
                if prompt.readiness() != Readiness::Shared {
                    break prompt;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(stale.readiness(), Readiness::Idle);
        assert!(navigation.close_window(window));
        timeout(Duration::from_secs(1), stale.withdrawn())
            .await
            .unwrap();
        navigation.open_window(window, None).unwrap();
        assert!(
            Box::pin(workspace.answer_runtime_stop(stale, true))
                .await
                .is_err()
        );
        assert!(!paths.socket().exists());

        Box::pin(live(&mut observer)).await;
        let approved = Box::pin(workspace.request_runtime_stop(&mut navigation, window))
            .await
            .unwrap();
        assert_eq!(approved.readiness(), Readiness::Shared);
        assert_eq!(approved.clients(), 2);
        assert_eq!(
            Box::pin(workspace.answer_runtime_stop(approved, true))
                .await
                .unwrap(),
            Some(UpdateOutcome::Committed)
        );
        let client = workspace.client_mut().unwrap();
        assert_eq!(client.state(), ReconnectState::Stopped);
        let acknowledged = client.stopped_runtime().unwrap().clone();
        assert!(!client.wake().unwrap());
        loop {
            match Box::pin(observer.step()).await.unwrap() {
                cate_desktop::LocalReconnectProgress::RuntimeStopped => break,
                cate_desktop::LocalReconnectProgress::Document(_) => {}
                event => panic!("observer disconnected before the Stop notice: {event:?}"),
            }
        }
        assert_eq!(observer.stopped_runtime(), Some(&acknowledged));
        drop(observer);
        assert_eq!(
            navigation.active_workspace(window),
            Some(&workspace.location())
        );
        drop(workspace);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());

        // Opening it again asks for it, so it opens anew.
        let mut reopened = DesktopDevice::open(configuration()).await.unwrap();
        let workspaces = reopened.workspaces();
        let mut resumed = Box::pin(workspaces.open(paths.workspace())).await.unwrap();
        finish_open_history(&mut resumed, workspaces.host()).await;
        let client = resumed.client_mut().unwrap();
        let epoch = &client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch;
        assert_ne!(epoch, &acknowledged.epoch);
        client.leave().await;
        client.persist().await.unwrap();
        drop(resumed);
        app_leaves(workspaces);
        wait_for_runtime_reaping(workspaces.host()).await;
        assert!(reopened.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn approved_busy_update_restarts_the_selected_build_and_decline_keeps_running() {
    use cate_model::{Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId};
    use cate_protocol::runtime_rpc::{Readiness, UpdateOutcome};

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let previous = install_update_source(&root);
        let (requested, key) = install_declared_and_key(&root, &executable(), |_| {});
        let idle = Duration::from_secs(1);
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "confirmed busy update".into(),
            client_features: vec![],
            idle_grace: idle,
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        let host = workspaces.host();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &requested)
            .await
            .unwrap();
        let declaration = workspaces
            .identity()
            .declaration("confirmed busy update".into(), vec![])
            .unwrap();
        let initial = Jobs(LocalWorkspaceHost::new());
        let mut old = initial.0.reserve(&paths).unwrap();
        let mut bootstrap = Box::new(
            Box::pin(old.open(
                &previous,
                fixture.root().join("bootstrap"),
                declaration.clone(),
                idle,
            ))
            .await
            .unwrap(),
        );
        drop(old);
        live(&mut bootstrap).await;
        let mut workspace = DesktopWorkspaceConnection::Local(Box::new(
            Box::pin(workspaces.open(paths.workspace())).await.unwrap(),
        ));
        bootstrap.stop();
        bootstrap.persist().await.unwrap();
        drop(bootstrap);
        assert!(finish_open_history(local_driver(&mut workspace), host).await);
        let window = std::num::NonZeroU64::new(1).unwrap();
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        navigation.open_window(window, None).unwrap();
        let client = workspace.client_mut().unwrap();
        client.decide_trust(true).unwrap();
        live(client).await;
        // An edit that only this runtime of the folder holds.
        let draft_path = paths.workspace().join("kept.txt");
        std::fs::write(&draft_path, b"base").unwrap();
        let folder = cate_transport::LocalAddress::from(paths.socket());
        let draft = edit_draft(&folder, None, |buffer| raw_edit(buffer, 4, 0, " draft")).await;
        assert!(draft.dirty);
        let panel = PanelId::new("active-terminal-at-update").unwrap();
        client
            .submit(cate_model::Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "retained panel".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::window(WindowId::main()),
                }],
                discard: Default::default(),
            })
            .unwrap();
        while client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .sequence
            == 0
        {
            client.step().await.unwrap();
        }
        let epoch = Box::pin(launch_busy_terminal(client)).await;

        let stop = Box::pin(workspace.request_runtime_stop(&mut navigation, window))
            .await
            .unwrap();
        assert_eq!(stop.readiness(), Readiness::Busy);
        // What the question names before it ends.
        assert!(
            stop.work()
                .iter()
                .map(|work| work.label.as_str())
                .eq(["sleep"])
        );
        assert!(
            Box::pin(workspace.answer_runtime_stop(stop, false))
                .await
                .unwrap()
                .is_none()
        );

        let mut stages = Vec::new();
        assert_eq!(
            Box::pin(automatic_update(
                local_driver(&mut workspace),
                host,
                &mut stages
            ))
            .await,
            IdleUpdateResult::Busy
        );
        assert_eq!(stages, [IdleUpdateProgress::Checking]);
        let mut withdrawn = workspace
            .request_busy_update(&mut navigation, window)
            .unwrap();
        assert_eq!(
            withdrawn.prompt().target(),
            &cate_protocol::VersionInfo::default()
        );
        assert!(navigation.close_window(window));
        timeout(Duration::from_secs(1), withdrawn.withdrawn())
            .await
            .unwrap();
        navigation.open_window(window, None).unwrap();
        assert!(workspace.answer_busy_update(host, withdrawn, true).is_err());
        assert_eq!(initial.0.tracked_jobs().unwrap(), 1);
        assert_eq!(host.tracked_jobs().unwrap(), 0);

        let declined = workspace
            .request_busy_update(&mut navigation, window)
            .unwrap();
        let duplicate = workspace
            .request_busy_update(&mut navigation, window)
            .unwrap();
        workspace.answer_busy_update(host, declined, false).unwrap();
        assert!(
            workspace
                .request_busy_update(&mut navigation, window)
                .is_none()
        );
        assert!(workspace.answer_busy_update(host, duplicate, true).is_err());
        let client = workspace.client_mut().unwrap();
        client.retry().unwrap();
        live(client).await;
        stages.clear();
        assert_eq!(
            Box::pin(automatic_update(
                local_driver(&mut workspace),
                host,
                &mut stages
            ))
            .await,
            IdleUpdateResult::Busy
        );
        let approved = workspace
            .request_busy_update(&mut navigation, window)
            .unwrap();
        let duplicate = workspace
            .request_busy_update(&mut navigation, window)
            .unwrap();
        workspace.answer_busy_update(host, approved, true).unwrap();
        assert!(workspace.answer_busy_update(host, duplicate, true).is_err());
        stages.clear();
        assert_eq!(
            Box::pin(automatic_update(
                local_driver(&mut workspace),
                host,
                &mut stages
            ))
            .await,
            IdleUpdateResult::Updated
        );
        assert!(
            workspace
                .request_busy_update(&mut navigation, window)
                .is_none()
        );
        let client = workspace.client_mut().unwrap();
        let snapshot = client.session().core().projection().unwrap().confirmed();
        assert_ne!(snapshot.epoch, epoch);
        assert!(snapshot.document.panels.contains_key(&panel));
        // The daemon took the folder over, with the edit and not the file.
        assert!(
            cate_transport::connect_local(&paths.socket())
                .await
                .is_err()
        );
        let daemon = cate_transport::LocalAddress::workspace_of_machine(
            cate_foundation::prepare_machine_socket(paths.data_root()).unwrap(),
            paths.runtime_id().to_owned(),
        );
        assert_eq!(std::fs::read(&draft_path).unwrap(), b"base");
        // Taken back, so that only the programs below keep it busy.
        let kept = edit_draft(&daemon, Some(&draft), |buffer| raw_edit(buffer, 4, 6, "")).await;
        assert!(!kept.dirty);
        // Work that starts between the click and the stop is not ended unasked.
        let idle = Box::pin(workspace.request_runtime_stop(&mut navigation, window))
            .await
            .unwrap();
        assert!(idle.work().is_empty());
        Box::pin(launch_busy_terminal(workspace.client_mut().unwrap())).await;
        assert_eq!(
            Box::pin(workspace.stop_without_work(idle)).await.unwrap(),
            UpdateOutcome::Busy
        );
        let stop = Box::pin(workspace.request_runtime_stop(&mut navigation, window))
            .await
            .unwrap();
        assert_eq!(stop.readiness(), Readiness::Busy);
        assert_eq!(
            Box::pin(workspace.answer_runtime_stop(stop, true))
                .await
                .unwrap(),
            Some(UpdateOutcome::Committed)
        );
        assert_eq!(workspace.client().unwrap().state(), ReconnectState::Stopped);
        drop(workspace);
        app_leaves(workspaces);
        wait_for_runtime_reaping(host).await;
        wait_for_runtime_reaping(&initial.0).await;
        assert!(desktop.finish_exit().await.unwrap().is_empty());
    }));
}

fn raw_edit(
    open: &cate_protocol::file_rpc::text::Head,
    start: u32,
    delete_bytes: u32,
    insert: &str,
) -> cate_protocol::file_rpc::text::Edit {
    cate_protocol::file_rpc::text::Edit {
        buffer: open.buffer,
        edit: cate_model::TextEdit {
            expected: open.version.clone(),
            start,
            delete_bytes,
            insert: insert.into(),
        },
    }
}

/// Edits a text draft as another device of the workspace would, then leaves:
/// a new one of `kept.txt`, or the one `held`, which must still be as it was.
async fn edit_draft(
    address: &cate_transport::LocalAddress,
    held: Option<&cate_protocol::file_rpc::text::Head>,
    edit: impl FnOnce(&cate_protocol::file_rpc::text::Head) -> cate_protocol::file_rpc::text::Edit,
) -> cate_protocol::file_rpc::text::Head {
    use cate_protocol::{Message, Reply, RpcMethod, VersionInfo, file_rpc, runtime_rpc as rpc};
    use cate_transport::{Frame, NegotiatedConnection};

    let stream = cate_transport::connect_local(address.socket())
        .await
        .unwrap();
    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: vec![161],
        name: "drafting device".into(),
        features: vec![],
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let version = VersionInfo::default();
    let peer = match address.workspace() {
        Some(workspace) => {
            let workspace = workspace.to_owned();
            NegotiatedConnection::connect_workspace(
                stream,
                version,
                declaration,
                workspace,
                deadline,
            )
            .await
        }
        None => NegotiatedConnection::connect_client(stream, version, declaration, deadline).await,
    }
    .unwrap();
    let (mut read, mut write) = peer.into_parts();
    // A connection's requests are numbered anew each.
    let mut last = 0;
    macro_rules! call {
        ($method:ty, $input:expr) => {{
            last += 1;
            write
                .enqueue(&Frame::Control(<$method>::request(last, $input).unwrap()))
                .unwrap();
            write.flush().await.unwrap();
            loop {
                let frame = timeout(Duration::from_secs(20), read.next_frame())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_or_else(|| panic!("hung up at {}", <$method>::SPEC.name));
                if let Frame::Control(Message::Response { id, reply }) = frame
                    && id == last
                {
                    let Reply::Ok(value) = reply else {
                        panic!("refused: {reply:?}");
                    };
                    break <$method>::decode_output(value).unwrap();
                }
            }
        }};
    }
    let head = match held {
        Some(held) => {
            let head = call!(
                file_rpc::TextHead,
                &file_rpc::text::Buffer {
                    buffer: held.buffer
                }
            );
            assert!(head.dirty);
            assert_eq!(head.version, held.version);
            head
        }
        None => call!(
            file_rpc::OpenText,
            &file_rpc::text::Open {
                path: file_rpc::FilePath::Utf8("kept.txt".into())
            }
        ),
    };
    let edited = call!(file_rpc::EditText, &edit(&head));
    // Said, so that this device is not counted on; the runtime may hang up
    // without an answer.
    write
        .enqueue(&Frame::Control(rpc::Leave::request(last + 1, &()).unwrap()))
        .unwrap();
    write.flush().await.unwrap();
    while let Ok(Ok(Some(frame))) = timeout(Duration::from_secs(5), read.next_frame()).await {
        if matches!(frame, Frame::Control(Message::Response { id, .. }) if id == last + 1) {
            break;
        }
    }
    edited
}

async fn launch_busy_terminal(client: &mut LocalReconnectSession) -> cate_model::EpochId {
    launch_program(client, "/bin/sleep", &["60"]).await.0
}

/// Starts a program in the workspace's first terminal.
async fn launch_program(
    client: &mut LocalReconnectSession,
    program: &str,
    args: &[&str],
) -> (cate_model::EpochId, u64) {
    use cate_client::SessionActionOutcome;
    use cate_protocol::{file_rpc::FilePath, terminal_rpc as terminal};

    client.refresh_terminal_sessions().unwrap();
    while client.session().terminal_sessions().catalog().is_none() {
        client.step().await.unwrap();
    }
    let session = client
        .session()
        .terminal_sessions()
        .catalog()
        .unwrap()
        .sessions[0]
        .id
        .clone();
    let epoch = session.epoch.clone();
    let launch = client
        .launch_terminal(terminal::LaunchRequest {
            session,
            operation: 1,
            program: FilePath::Utf8(program.into()),
            args: args.iter().map(|arg| (*arg).into()).collect(),
            environment: Default::default(),
            size: cate_protocol::terminal_screen::Size {
                cols: 80,
                rows: 24,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal::LaunchPalette {
                ansi: [[0; 3]; 16],
                foreground: [255; 3],
                background: [0; 3],
                cursor: [255; 3],
            },
        })
        .unwrap();
    let result = loop {
        if let Some(result) = client.take_terminal_action_result() {
            break result;
        }
        client.step().await.unwrap();
    };
    assert_eq!(result.action, launch);
    let Ok(SessionActionOutcome::Launch(terminal::LaunchOutcome::Started { terminal, .. })) =
        result.result
    else {
        panic!("the terminal did not start");
    };
    (epoch, terminal)
}

fn local_driver(connection: &mut DesktopWorkspaceConnection) -> &mut LocalSelectedWorkspace {
    let DesktopWorkspaceConnection::Local(workspace) = connection else {
        panic!("expected local workspace fixture");
    };
    workspace
}

/// After an app update that changed the protocol, the daemon of the version
/// before still serves this computer. Nothing runs there, so nobody is asked.
#[test]
fn an_idle_older_daemon_of_this_computer_that_speaks_another_protocol_is_replaced() {
    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let source = PathBuf::from(
            std::env::var_os("CATE_TEST_REPAIR_SOURCE_ENGINE").expect("use cargo xtask test"),
        );
        let mut older = cate_test_support::FixtureProcess::spawn(
            std::process::Command::new(&source)
                .arg("serve")
                .arg("--data-root")
                .arg(paths.data_root())
                .env_clear(),
        )
        .unwrap();
        older.read_json("").await.unwrap();
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root.clone(),
            release_key: key,
            client_name: "updated app".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(3),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces
            .engine_pins()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut workspace = Box::pin(workspaces.open(paths.workspace())).await.unwrap();
        timeout(Duration::from_secs(60), async {
            loop {
                if let Some(client) = workspace.client()
                    && matches!(client.state(), ReconnectState::Live { .. })
                {
                    break;
                }
                if let Some(client) = workspace.client_mut() {
                    decline_fixture_trust(client);
                }
                match Box::pin(workspace.step(workspaces.host())).await.unwrap() {
                    SelectedWorkspaceProgress::UpdateFinished(result) => {
                        assert_eq!(result.unwrap(), Some(IdleUpdateResult::Updated));
                    }
                    SelectedWorkspaceProgress::HistoryRecorded(result) => {
                        result.unwrap();
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("the workspace did not come back on the new daemon");
        assert!(workspace.busy_update_prompt().is_none());
        drop(older);
        drop(workspace);
        app_leaves(workspaces);
        desktop.finish_exit().await.unwrap();
    }));
}

/// Only workspaces of other computers may be open: this computer's daemon is
/// brought up to date from the list of its workspaces.
#[test]
fn an_idle_older_daemon_of_this_computer_is_replaced_with_no_workspace_open() {
    replaced_with_no_workspace_open("CATE_TEST_UPDATE_SOURCE_ENGINE");
}

#[test]
fn an_idle_older_daemon_of_another_protocol_is_replaced_with_no_workspace_open() {
    replaced_with_no_workspace_open("CATE_TEST_REPAIR_SOURCE_ENGINE");
}

fn replaced_with_no_workspace_open(source: &'static str) {
    run(Box::pin(async move {
        let (fixture, paths) = fixture();
        let root = fixture.root().join("engines");
        let source = PathBuf::from(std::env::var_os(source).expect("use cargo xtask test"));
        let mut older = cate_test_support::FixtureProcess::spawn(
            std::process::Command::new(&source)
                .arg("serve")
                .arg("--data-root")
                .arg(paths.data_root())
                .env_clear(),
        )
        .unwrap();
        older.read_json("").await.unwrap();
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let data = DataPaths::new(paths.data_root()).unwrap();
        let target = installed.release().manifest().target.clone();
        DeviceEnginePins::initialize(data.device.clone(), root.clone(), target)
            .await
            .unwrap()
            .select_current(&InstalledEngineVerifier::new(), &installed)
            .await
            .unwrap();
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: paths.data_root().to_owned(),
            engine_root: root,
            release_key: key,
            client_name: "updated app".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(3),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        workspaces.settled();
        timeout(Duration::from_secs(60), older.wait())
            .await
            .expect("the older daemon was left running")
            .unwrap();
        // The new one answers the list.
        timeout(Duration::from_secs(30), async {
            while !workspaces.computers().read(|list| {
                list.computer(cate_client::THIS_COMPUTER)
                    .is_some_and(|one| one.state == Some(cate_client::ComputerState::Connected))
            }) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the new daemon did not answer the list");
        app_leaves(workspaces);
        desktop.finish_exit().await.unwrap();
    }));
}

#[test]
fn selected_workspace_repairs_an_incompatible_engine_after_its_client_leaves() {
    run_incompatible_repair(false);
}

#[test]
fn selected_workspace_requires_fresh_approval_to_repair_a_busy_incompatible_engine() {
    run_incompatible_repair(true);
}

fn run_incompatible_repair(busy: bool) {
    use cate_client::ConnectionFailure;
    use cate_protocol::{Message, Reply, RpcMethod, VersionInfo, file_rpc, runtime_rpc as rpc};
    use cate_transport::{Frame, NegotiatedConnection};

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let draft_path = paths.workspace().join("repair-draft.txt");
        std::fs::write(&draft_path, b"base").unwrap();
        let root = fixture.root().join("engines");
        let source = PathBuf::from(
            std::env::var_os("CATE_TEST_REPAIR_SOURCE_ENGINE").expect("use cargo xtask test"),
        );
        let previous = install_declared(&root, &source, |manifest| {
            manifest.build = "cate-test-repair-source".into();
            manifest.version = std::env::var("CATE_TEST_UPDATE_SOURCE_VERSION").unwrap();
            manifest.compatibility -= 1;
        });
        let (requested, key) = install_declared_and_key(&root, &executable(), |_| {});
        let pins = DeviceEnginePins::initialize(
            fixture.root().join("device"),
            root,
            requested.release().manifest().target.clone(),
        )
        .await
        .unwrap();
        assert!(
            pins.select_current(&InstalledEngineVerifier::new(), &requested)
                .await
                .unwrap()
        );
        let host = Jobs(LocalWorkspaceHost::new());
        let idle = Duration::from_secs(3);
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![159],
            name: "repairing client".into(),
            features: vec![],
        };
        let mut job = host.0.reserve(&paths).unwrap();
        let bootstrap = Box::pin(job.open(
            &previous,
            fixture.root().join("bootstrap"),
            declaration.clone(),
            Duration::from_secs(20),
        ))
        .await
        .unwrap();
        let blocked = ReconnectState::Blocked {
            reason: ConnectionFailure::Incompatible,
        };
        assert_eq!(bootstrap.state(), blocked);
        assert!(bootstrap.session().core().projection().is_none());
        let previous_pid = job.pid().unwrap().unwrap();
        drop((bootstrap, job));
        let mut older_version = VersionInfo::default();
        older_version.compatibility -= 1;
        let stream = cate_transport::connect_local(&paths.socket())
            .await
            .unwrap();
        let observer = NegotiatedConnection::connect_client(
            stream,
            older_version,
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![160],
                name: "older compatible observer".into(),
                features: vec![],
            },
            tokio::time::Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap();
        let (mut read, mut write) = observer.into_parts();
        write
            .enqueue(&Frame::Control(
                rpc::UpdateReadiness::request(1, &()).unwrap(),
            ))
            .unwrap();
        write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(value),
        })) = read.next_frame().await.unwrap()
        else {
            panic!("compatible observer was not admitted");
        };
        let epoch = rpc::UpdateReadiness::decode_output(value).unwrap().epoch;
        let draft = if busy {
            write
                .enqueue(&Frame::Control(
                    file_rpc::OpenText::request(
                        2,
                        &file_rpc::text::Open {
                            path: file_rpc::FilePath::Utf8("repair-draft.txt".into()),
                        },
                    )
                    .unwrap(),
                ))
                .unwrap();
            write.flush().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id: 2,
                reply: Reply::Ok(value),
            })) = read.next_frame().await.unwrap()
            else {
                panic!("older runtime refused the text buffer");
            };
            let open = file_rpc::OpenText::decode_output(value).unwrap();
            write
                .enqueue(&Frame::Control(
                    file_rpc::EditText::request(
                        3,
                        &file_rpc::text::Edit {
                            buffer: open.buffer,
                            edit: cate_model::TextEdit {
                                expected: open.version,
                                start: 4,
                                delete_bytes: 0,
                                insert: " draft".into(),
                            },
                        },
                    )
                    .unwrap(),
                ))
                .unwrap();
            write.flush().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id: 3,
                reply: Reply::Ok(value),
            })) = read.next_frame().await.unwrap()
            else {
                panic!("older runtime refused the text edit");
            };
            let edited = file_rpc::EditText::decode_output(value).unwrap();
            assert!(edited.dirty);
            Some(edited)
        } else {
            None
        };
        let mut workspace = Box::new(
            Box::pin(host.0.open_selected(
                &paths,
                move || std::future::ready(Ok(pins.clone())),
                key,
                fixture.root().join("client"),
                declaration.clone(),
                idle,
            ))
            .await
            .unwrap(),
        );
        assert_eq!(workspace.client().unwrap().state(), blocked);
        let mut stages = Vec::new();
        assert_eq!(
            Box::pin(automatic_update(&mut workspace, &host.0, &mut stages)).await,
            IdleUpdateResult::Shared
        );
        assert_eq!(stages, [IdleUpdateProgress::Checking]);
        assert_eq!(workspace.client().unwrap().state(), blocked);
        assert!(workspace.busy_update_prompt().is_none());
        assert!(
            timeout(Duration::from_millis(10), Box::pin(workspace.step(&host.0)))
                .await
                .is_err()
        );
        drop((read, write));
        workspace.client_mut().unwrap().retry().unwrap();
        if busy {
            stages.clear();
            assert_eq!(
                Box::pin(automatic_update(&mut workspace, &host.0, &mut stages)).await,
                IdleUpdateResult::Busy
            );
            assert_eq!(stages, [IdleUpdateProgress::Checking]);
            assert_eq!(workspace.client().unwrap().state(), blocked);
            let first = workspace.busy_update_prompt().unwrap().clone();
            assert_eq!(first.target(), &VersionInfo::default());
            workspace
                .decide_busy_update(&host.0, &first, false)
                .unwrap();
            assert!(workspace.busy_update_prompt().is_none());
            assert_eq!(host.0.tracked_jobs().unwrap(), 1);
            workspace.client_mut().unwrap().retry().unwrap();
            stages.clear();
            assert_eq!(
                Box::pin(automatic_update(&mut workspace, &host.0, &mut stages)).await,
                IdleUpdateResult::Busy
            );
            let approved = workspace.busy_update_prompt().unwrap().clone();
            assert!(workspace.decide_busy_update(&host.0, &first, true).is_err());
            workspace
                .decide_busy_update(&host.0, &approved, true)
                .unwrap();
            assert!(
                workspace
                    .decide_busy_update(&host.0, &approved, true)
                    .is_err()
            );
        }
        stages.clear();
        assert_eq!(
            Box::pin(automatic_update(&mut workspace, &host.0, &mut stages)).await,
            IdleUpdateResult::Updated
        );
        assert_eq!(
            stages,
            [
                IdleUpdateProgress::Checking,
                IdleUpdateProgress::Verifying,
                IdleUpdateProgress::Stopping,
                IdleUpdateProgress::Launching,
                IdleUpdateProgress::Synchronizing
            ]
        );
        let client = workspace.client_mut().unwrap();
        assert!(!client.session().workspace_ready());
        assert_eq!(
            client.session().trust().unwrap().state(),
            cate_client::TrustState::AwaitingDecision
        );
        assert_eq!(
            client.session().peer_version(),
            Some(&VersionInfo::default())
        );
        assert_ne!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );
        live(client).await;
        if let Some(draft) = draft {
            let stream = cate_transport::connect_local(&paths.socket())
                .await
                .unwrap();
            let peer = NegotiatedConnection::connect_client(
                stream,
                VersionInfo::default(),
                declaration,
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
            let (mut read, mut write) = peer.into_parts();
            write
                .enqueue(&Frame::Control(
                    file_rpc::TextHead::request(
                        1,
                        &file_rpc::text::Buffer {
                            buffer: draft.buffer,
                        },
                    )
                    .unwrap(),
                ))
                .unwrap();
            write.flush().await.unwrap();
            let Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(value),
            })) = read.next_frame().await.unwrap()
            else {
                panic!("replacement runtime did not reopen the published draft");
            };
            let restored = file_rpc::TextHead::decode_output(value).unwrap();
            assert!(restored.dirty);
            assert_eq!(restored.version, draft.version);
            assert_eq!(std::fs::read(draft_path).unwrap(), b"base");
        }
        client.stop();
        client.persist().await.unwrap();
        if busy {
            // The recovered draft retains the runtime. Stop only the children
            // handed off by this fixture host so the normal shutdown runs.
            let mut children = Children(host.0.finish_exit().await.unwrap());
            assert!(!children.0.is_empty());
            for child in &mut children.0 {
                if child.id() != previous_pid && child.try_wait().unwrap().is_none() {
                    let pid =
                        rustix::process::Pid::from_raw(child.id().try_into().unwrap()).unwrap();
                    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
                }
                let status = loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        break status;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                };
                assert!(status.success());
            }
            return;
        }
        timeout(Duration::from_secs(7), async {
            while host.0.tracked_jobs().unwrap() != 0 {
                for event in host.0.step().await.unwrap() {
                    assert!(
                        matches!(event, RuntimeJobEvent::Exited { status, .. } if status.success())
                    );
                }
            }
        })
        .await
        .unwrap();
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn workspace_boot_uses_saved_engine_only_when_it_needs_a_launch() {
    run(async {
        let (fixture, paths) = fixture();
        let device = fixture.root().join("device");
        let root = fixture.root().join("installed");
        let (installed, key) = install_declared_and_key(&root, &executable(), |_| {});
        let target = installed.release().manifest().target.clone();
        let pins = DeviceEnginePins::initialize(device.clone(), root.clone(), target.clone())
            .await
            .unwrap();
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![146],
            name: "saved build fixture".into(),
            features: vec![],
        };
        let host = Jobs(LocalWorkspaceHost::new());
        let mut job = host.0.reserve(&paths).unwrap();
        let recover = fixture.root().join("client");
        let owner = || DeviceEnginePins::open(device.clone(), root.clone(), target.clone());
        let idle = Duration::from_secs(1);
        assert!(
            matches!(job.open_selected(owner(), key, recover.clone(), declaration.clone(), idle).await,
                Err(DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
        );
        assert!(job.pid().unwrap().is_none());
        assert!(!paths.directory().exists() && !recover.exists());
        assert!(
            pins.select_current(&InstalledEngineVerifier::new(), &installed)
                .await
                .unwrap()
        );
        drop((pins, installed));
        let (other_key, _) = SigningKey::generate().unwrap();
        assert!(
            job.open_selected(
                owner(),
                *other_key.public_key(),
                recover.clone(),
                declaration.clone(),
                idle,
            )
            .await
            .is_err()
        );
        assert!(job.pid().unwrap().is_none());
        assert!(!paths.directory().exists() && !recover.exists());

        let mut client = job
            .open_selected(owner(), key, recover, declaration.clone(), idle)
            .await
            .unwrap();
        assert!(job.pid().unwrap().is_some());
        drop(job);
        live(&mut client).await;
        let epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        assert_eq!(
            client.session().peer_version(),
            Some(&cate_protocol::VersionInfo::default())
        );

        let state = device.join("engine-pins.json");
        std::fs::write(&state, b"{broken").unwrap();
        let mut reused = host.0.reserve(&paths).unwrap();
        let mut observer = reused
            .open_selected(
                owner(),
                key,
                fixture.root().join("observer"),
                declaration,
                idle,
            )
            .await
            .unwrap();
        assert!(reused.pid().unwrap().is_none());
        drop(reused);
        live(&mut observer).await;
        assert_eq!(
            observer
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );
        assert_eq!(std::fs::read(state).unwrap(), b"{broken");
        for session in [&mut observer, &mut client] {
            session.stop();
            session.persist().await.unwrap();
        }
        timeout(Duration::from_secs(5), async {
            while host.0.tracked_jobs().unwrap() != 0 {
                for event in host.0.step().await.unwrap() {
                    assert!(
                        matches!(event, RuntimeJobEvent::Exited {status, ..} if status.success())
                    );
                }
            }
        })
        .await
        .unwrap();
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    });
}

#[test]
fn native_boot_launches_once_reuses_the_runtime_and_leaves_idle_lifetime_to_the_engine() {
    run(async {
        let (fixture, paths) = fixture();
        prepare_private_directory(paths.directory()).unwrap();
        let log = paths.directory().join("runtime.log");
        let previous = paths.directory().join("runtime.log.previous");
        let old = vec![b'x'; 6 * 1024 * 1024];
        for (path, bytes) in [(&log, old.as_slice()), (&previous, b"older diagnostics")] {
            std::fs::write(path, bytes).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let identity = DeviceIdentity::open(fixture.root().join("device"))
            .await
            .unwrap();
        let jobs = Jobs(LocalWorkspaceHost::new());
        let mut candidate = jobs.0.reserve(&paths).unwrap();
        let candidate_id = candidate.id();
        let install_root = fixture.root().join("engines");
        let installed =
            tokio::task::spawn_blocking(move || install_fixture(&install_root, &executable()))
                .await
                .unwrap();
        let mut first = candidate
            .open(
                &installed,
                fixture.root().join("c1"),
                identity.declaration("first client".into(), vec![]).unwrap(),
                Duration::from_secs(1),
            )
            .await
            .unwrap();
        assert!(matches!(
            first.state(),
            ReconnectState::Synchronizing { .. }
        ));
        assert!(
            first.session().core().projection().is_none(),
            "negotiation alone cannot create document readiness"
        );
        let pid =
            rustix::process::Pid::from_raw(candidate.pid().unwrap().unwrap().try_into().unwrap())
                .unwrap();
        drop(candidate);
        assert_eq!(jobs.0.tracked_jobs().unwrap(), 1);
        assert_eq!(rustix::process::getsid(Some(pid)).unwrap(), pid);
        assert_eq!(rustix::process::getpgid(Some(pid)).unwrap(), pid);
        live(&mut first).await;
        let epoch = first
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        assert!(std::fs::metadata(&log).unwrap().len() < 512);
        let ready_log = std::fs::read_to_string(&log).unwrap();
        let assert_record = |record: &str, outcome: &str| {
            let (timestamp, message) = record
                .split_once("] [info] [runtime] ")
                .expect("structured runtime lifecycle log");
            assert!(timestamp.starts_with('[') && timestamp.ends_with('Z'));
            assert_eq!(message, format!("{} {outcome}\n", epoch.as_str()));
        };
        assert_record(&ready_log, "ready");
        assert_eq!(std::fs::read(&previous).unwrap(), old);
        assert_eq!(
            std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            first.session().peer_version(),
            Some(&cate_protocol::VersionInfo::default())
        );
        first.persist().await.unwrap();
        let other = DeviceIdentity::open(fixture.root().join("other-device"))
            .await
            .unwrap();
        let mut no_candidate = jobs.0.reserve(&paths).unwrap();
        // Reuse must not require an unused selected build, or compare the
        // existing runtime to that selected build's identity.
        let unused = install_declared(
            &fixture.root().join("unused-engine"),
            &executable(),
            |manifest| manifest.build = "another-selected-build".into(),
        );
        std::fs::remove_file(unused.verified_executable().unwrap()).unwrap();
        let mut second = no_candidate
            .open(
                &unused,
                fixture.root().join("c2"),
                other.declaration("second client".into(), vec![]).unwrap(),
                Duration::from_secs(1),
            )
            .await
            .unwrap();
        assert_eq!(no_candidate.pid().unwrap(), None);
        drop(no_candidate);
        live(&mut second).await;
        assert_eq!(std::fs::read_to_string(&log).unwrap(), ready_log);
        assert_eq!(
            first
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            second
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch
        );
        second.stop();
        second.persist().await.unwrap();
        drop(second);
        assert!(jobs.0.reap().unwrap().is_empty());
        assert_eq!(jobs.0.tracked_jobs().unwrap(), 1);
        first.stop();
        assert!(first.session().peer_version().is_none());
        first.persist().await.unwrap();
        drop(first);
        timeout(Duration::from_secs(5), async {
            loop {
                let events = jobs.0.step().await.unwrap();
                if !events.is_empty() {
                    assert_eq!(events.len(), 1);
                    let RuntimeJobEvent::Exited {
                        job,
                        pid: exited_pid,
                        status,
                        endpoint,
                    } = &events[0]
                    else {
                        panic!("failed to reap owned candidate");
                    };
                    assert_eq!(*job, candidate_id);
                    assert_eq!(*exited_pid, u32::try_from(pid.as_raw_pid()).unwrap());
                    assert_eq!(endpoint, &paths.socket());
                    assert!(status.success());
                    break;
                }
            }
        })
        .await
        .expect("idle runtime must exit and be reaped");
        assert_eq!(jobs.0.tracked_jobs().unwrap(), 0);
        assert!(!paths.socket().exists());
        let final_log = std::fs::read_to_string(log).unwrap();
        let stopped = final_log
            .strip_prefix(&ready_log)
            .expect("the original readiness record is retained");
        assert_record(stopped, "stopped");
        assert_eq!(std::fs::read(previous).unwrap(), old);
        assert!(jobs.0.finish_exit().await.unwrap().is_empty());
        assert!(
            matches!(jobs.0.reserve(&paths), Err(error) if error.kind()==io::ErrorKind::BrokenPipe)
        );
    });
}

#[test]
fn startup_host_handoff_freezes_admission_and_does_not_stop_a_live_workspace() {
    run(async {
        let (fixture, paths) = fixture();
        let identity = DeviceIdentity::open(fixture.root().join("device"))
            .await
            .unwrap();
        let install_root = fixture.root().join("engines");
        let installed =
            tokio::task::spawn_blocking(move || install_fixture(&install_root, &executable()))
                .await
                .unwrap();
        let use_lock = installed.installation_root().join(format!(
            ".use-{}.lock",
            installed.release().manifest().build
        ));
        let mut host = Jobs(LocalWorkspaceHost::new());
        let mut startup = host.0.reserve(&paths).unwrap();
        let mut first = startup
            .open(
                &installed,
                fixture.root().join("first"),
                identity.declaration("host client".into(), vec![]).unwrap(),
                Duration::from_secs(1),
            )
            .await
            .unwrap();
        live(&mut first).await;
        let pid = startup.pid().unwrap().unwrap();
        host.0.begin_exit().unwrap();
        assert!(
            matches!(host.0.reserve(&paths), Err(error) if error.kind()==io::ErrorKind::BrokenPipe)
        );
        assert!(
            matches!(host.0.try_finish_exit(), Err(error) if error.kind()==io::ErrorKind::WouldBlock)
        );
        // The lease must be released explicitly; attempted handoff lost nothing.
        assert_eq!(host.0.candidate_pid(startup.id()).unwrap(), Some(pid));
        drop(startup);
        let mut children = Children(host.0.finish_exit().await.unwrap());
        assert_eq!(children.0.len(), 1);
        assert_eq!(children.0[0].id(), pid);
        assert!(children.0[0].try_wait().unwrap().is_none());
        assert_eq!(host.0.tracked_jobs().unwrap(), 0);
        let retirement_root = installed.installation_root().to_owned();
        let release = installed.release().clone();
        drop((host, installed));
        assert!(
            matches!(PrivateFileLock::try_existing(&use_lock, FileLockMode::Exclusive),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
        assert_eq!(
            release.retire(&retirement_root).unwrap(),
            EngineRetirement::InUse
        );
        // Another client can still use this exact epoch without a launchable
        // executable. A stopped/restarted workspace cannot satisfy this proof.
        let other = DeviceIdentity::open(fixture.root().join("observer-device"))
            .await
            .unwrap();
        let mut candidate = None;
        let mut observer = open_local_workspace(
            &paths,
            &fixture.root().join("absent-engine"),
            fixture.root().join("observer"),
            other
                .declaration("other application".into(), vec![])
                .unwrap(),
            &mut candidate,
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        live(&mut observer).await;
        assert!(candidate.is_none());
        assert_eq!(
            first
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            observer
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch
        );
        first.stop();
        first.persist().await.unwrap();
        observer.stop();
        observer.persist().await.unwrap();
        drop((first, observer));
        timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = children.0[0].try_wait().unwrap() {
                    assert!(status.success());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!paths.socket().exists());
        assert!(PrivateFileLock::try_existing(&use_lock, FileLockMode::Exclusive).is_ok());
        assert_eq!(
            release.retire(&retirement_root).unwrap(),
            EngineRetirement::Removed
        );
    });
}

#[test]
fn dropping_the_startup_host_closes_surviving_leases_before_any_client_state() {
    run(async {
        let (fixture, paths) = fixture();
        let source = fixture.root().join("unused-input");
        std::fs::write(&source, b"never executed").unwrap();
        let installed = install_fixture(&fixture.root().join("engines"), &source);
        let host = LocalWorkspaceHost::new();
        let mut startup = host.reserve(&paths).unwrap();
        drop(host);
        let recovery = fixture.root().join("recovery");
        let result = startup
            .open(
                &installed,
                recovery.clone(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![1],
                    name: "late startup".into(),
                    features: vec![],
                },
                Duration::from_secs(1),
            )
            .await;
        assert!(
            matches!(result, Err(DocumentTransportError::Io(error)) if error.kind()==io::ErrorKind::BrokenPipe)
        );
        assert!(startup.pid().unwrap().is_none());
        assert!(!recovery.exists());
        assert!(!paths.directory().exists());
    });
}
#[test]
fn project_owned_or_corrupt_recovery_is_refused_before_starting_a_process() {
    run(async {
        let (fixture, paths) = fixture();
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![1],
            name: "refusal fixture".into(),
            features: vec![],
        };
        let mut candidate = None;
        let inside = paths.workspace().join("recovery");
        let error = open_local_workspace(
            &paths,
            &executable(),
            inside.clone(),
            declaration.clone(),
            &mut candidate,
            Duration::from_secs(1),
        )
        .await
        .err()
        .unwrap();
        assert!(
            matches!(error, DocumentTransportError::Io(error) if error.kind()==io::ErrorKind::InvalidInput)
        );
        assert!(!inside.exists());
        assert!(candidate.is_none());
        let alias = fixture.root().join("project-alias");
        symlink(paths.workspace(), &alias).unwrap();
        assert!(
            open_local_workspace(
                &paths,
                &executable(),
                alias.join("recovery"),
                declaration.clone(),
                &mut candidate,
                Duration::from_secs(1)
            )
            .await
            .is_err()
        );
        assert!(candidate.is_none());
        assert!(!inside.exists());
        let corrupt = fixture.root().join("corrupt");
        cate_foundation::prepare_private_directory(&corrupt).unwrap();
        let file = corrupt.join("document-recovery.json");
        std::fs::write(&file, b"{broken").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            open_local_workspace(
                &paths,
                &executable(),
                corrupt,
                declaration,
                &mut candidate,
                Duration::from_secs(1)
            )
            .await,
            Err(DocumentTransportError::Recovery(_))
        ));
        assert!(candidate.is_none());
        assert_eq!(std::fs::read(file).unwrap(), b"{broken");
        assert!(
            !paths.directory().exists(),
            "failed client storage must not start runtime state"
        );
    });
}

#[test]
fn changed_runtime_namespace_is_refused_before_client_state_or_process_creation() {
    run(async {
        let (fixture, paths) = fixture();
        // A previously absent, external data root was redirected into the
        // project after configuration. A boot must not follow that change.
        symlink(paths.workspace(), paths.data_root()).unwrap();
        let recovery = fixture.root().join("recovery");
        let mut candidate = None;
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![1],
            name: "namespace fixture".into(),
            features: vec![],
        };
        let result = open_local_workspace(
            &paths,
            &executable(),
            recovery.clone(),
            declaration,
            &mut candidate,
            Duration::from_secs(1),
        )
        .await;
        assert!(
            matches!(result, Err(DocumentTransportError::Io(error)) if error.kind()==io::ErrorKind::InvalidInput)
        );
        assert!(candidate.is_none());
        assert!(!recovery.exists());
        assert!(!paths.workspace().join("workspaces").exists());
    });
}

#[test]
fn installed_boot_refuses_tampering_and_project_owned_installations_before_client_state() {
    run(async {
        let (fixture, paths) = fixture();
        let source = fixture.root().join("binary-fixture");
        std::fs::write(&source, b"never executed").unwrap();
        let installed = install_fixture(&fixture.root().join("engines"), &source);
        let executable = installed.verified_executable().unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(&executable, b"tampered bytes").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o500)).unwrap();
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![1],
            name: "install refusal".into(),
            features: vec![],
        };
        let recovery = fixture.root().join("recovery");
        let mut candidate = None;
        assert!(matches!(
            open_installed_local_workspace(
                &InstalledEngineVerifier::new(),
                &paths,
                &installed,
                recovery.clone(),
                declaration.clone(),
                &mut candidate,
                Duration::from_secs(1),
            )
            .await,
            Err(DocumentTransportError::Installation(
                EngineInstallError::Integrity
            ))
        ));
        assert!(candidate.is_none());
        assert!(!recovery.exists());
        let project_install = install_fixture(&paths.workspace().join("engines"), &source);
        assert!(matches!(open_installed_local_workspace(
            &InstalledEngineVerifier::new(),
            &paths, &project_install, recovery.clone(), declaration, &mut candidate,
            Duration::from_secs(1),
        ).await, Err(DocumentTransportError::Io(error)) if error.kind()==io::ErrorKind::InvalidInput));
        assert!(candidate.is_none());
        assert!(!recovery.exists());
        assert!(!paths.directory().exists());
    });
}

#[test]
fn an_older_native_peer_offers_repair_with_the_exact_selected_build() {
    run_private_older_peer_repair("0.0.0-beta.7", RepairFixtureAction::Offer);
}

#[test]
fn approving_repair_replaces_an_incompatible_runtime_with_the_exact_selected_build() {
    run_private_older_peer_repair("0.0.0-beta.9", RepairFixtureAction::Confirm);
}

#[test]
fn acknowledged_repair_times_out_if_the_old_runtime_keeps_its_socket() {
    run_private_older_peer_repair("0.0.0-beta.9", RepairFixtureAction::StallAfterCommit);
}

#[test]
fn repair_stays_in_progress_until_the_replacement_workspace_synchronizes() {
    run_private_older_peer_repair("0.0.0", RepairFixtureAction::ReleaseAfterCommit);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RepairFixtureAction {
    Offer,
    Confirm,
    StallAfterCommit,
    ReleaseAfterCommit,
}

fn run_private_older_peer_repair(product: &str, action: RepairFixtureAction) {
    use cate_client::ConnectionFailure;
    use cate_protocol::{Compatibility, Message, RpcMethod, VersionInfo, runtime_rpc as rpc};
    use cate_transport::{Frame, LocalListener, NegotiatedConnection};

    run(Box::pin(async {
        let (fixture, paths) = fixture();
        let engine_root = fixture.root().join("engines");
        let (installed, key) = install_declared_and_key(&engine_root, &executable(), |_| {});
        let release = installed.release().manifest();
        let pins = DeviceEnginePins::initialize(
            fixture.root().join("device"),
            engine_root,
            release.target.clone(),
        )
        .await
        .unwrap();
        assert!(
            pins.select_current(&InstalledEngineVerifier::new(), &installed)
                .await
                .unwrap()
        );
        let mut target = VersionInfo::default();
        target.product = release.version.clone();
        target.build = Some(Box::new(cate_protocol::BuildInfo {
            id: Some(release.build.clone()),
            target: release.target.clone(),
        }));
        let offered = VersionInfo {
            product: product.into(),
            compatibility: target.compatibility - 1,
            build: Some(Box::new(cate_protocol::BuildInfo {
                id: Some("private-older-fixture".into()),
                target: release.target.clone(),
            })),
            ..target.clone()
        };

        prepare_private_directory(paths.directory()).unwrap();
        let socket = paths.socket();
        let listener = LocalListener::bind(&socket).unwrap();
        let advertised = offered.clone();
        let old_epoch = cate_model::EpochId::new("occupied-runtime").unwrap();
        let served_epoch = old_epoch.clone();
        let (release_old_socket, keep_old_socket) = tokio::sync::oneshot::channel();
        let (report_commit, commit_acknowledged) = tokio::sync::oneshot::channel();
        let readiness = tokio::spawn(async move {
            let mut readiness_checks = 0;
            loop {
                let stream = listener.accept().await.unwrap();
                let Ok(connection) = NegotiatedConnection::accept(
                    stream,
                    advertised.clone(),
                    tokio::time::Instant::now() + Duration::from_secs(5),
                )
                .await
                else {
                    continue;
                };
                assert_eq!(connection.compatibility(), Compatibility::RecoveryOnly);
                let (mut read, mut write) = connection.into_parts();
                let Some(Frame::Control(Message::Request { id, method, params })) =
                    read.next_frame().await.unwrap()
                else {
                    continue;
                };
                assert_eq!(method, rpc::REPAIR_READINESS);
                rpc::RepairReadiness::decode_params(params).unwrap();
                readiness_checks += 1;
                write
                    .enqueue(&Frame::Control(Message::Response {
                        id,
                        reply: rpc::RepairReadiness::reply(&rpc::UpdateStatus {
                            epoch: served_epoch.clone(),
                            readiness: rpc::Readiness::Busy,
                        })
                        .unwrap(),
                    }))
                    .unwrap();
                write.flush().await.unwrap();
                if action == RepairFixtureAction::Offer {
                    return readiness_checks;
                }
                if readiness_checks == 1 {
                    continue;
                }
                let Some(Frame::Control(Message::Request { id, method, params })) =
                    read.next_frame().await.unwrap()
                else {
                    panic!("approved repair must commit on its readiness connection");
                };
                assert_eq!(method, rpc::COMMIT_CONFIRMED_REPAIR);
                let request = rpc::CommitConfirmedRepair::decode_params(params).unwrap();
                assert_eq!(request.expected_epoch, served_epoch);
                write
                    .enqueue(&Frame::Control(Message::Response {
                        id,
                        reply: rpc::CommitConfirmedRepair::reply(&rpc::UpdateOutcome::Committed)
                            .unwrap(),
                    }))
                    .unwrap();
                write.flush().await.unwrap();
                if action == RepairFixtureAction::ReleaseAfterCommit {
                    report_commit.send(()).unwrap();
                }
                if matches!(
                    action,
                    RepairFixtureAction::StallAfterCommit | RepairFixtureAction::ReleaseAfterCommit
                ) {
                    keep_old_socket.await.unwrap();
                }
                fs::remove_file(socket).unwrap();
                return readiness_checks;
            }
        });

        let host = Jobs(LocalWorkspaceHost::new());
        let mut workspace = Box::new(
            Box::pin(host.0.open_selected(
                &paths,
                move || std::future::ready(Ok(pins.clone())),
                key,
                fixture.root().join("client"),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![181],
                    name: "private runtime upgrade fixture".into(),
                    features: vec![],
                },
                Duration::from_secs(1),
            ))
            .await
            .unwrap(),
        );
        let blocked = ReconnectState::Blocked {
            reason: ConnectionFailure::Incompatible,
        };
        let attached = workspace.client().unwrap();
        assert_eq!(attached.state(), blocked);
        assert!(
            matches!(attached.failure(), Some(DocumentTransportError::Incompatible(peer)) if peer == &offered)
        );
        let mut stages = Vec::new();
        assert_eq!(
            Box::pin(automatic_update(&mut workspace, &host.0, &mut stages)).await,
            IdleUpdateResult::Busy
        );
        assert_eq!(stages, [IdleUpdateProgress::Checking]);
        let prompt = workspace
            .busy_update_prompt()
            .expect("offer repair for a busy older runtime");
        assert_eq!(prompt.target(), &target);
        assert_eq!(workspace.client().unwrap().state(), blocked);
        assert!(
            workspace
                .client()
                .unwrap()
                .session()
                .core()
                .projection()
                .is_none()
        );
        if action == RepairFixtureAction::Offer {
            assert_eq!(readiness.await.unwrap(), 1);
        } else {
            let prompt = prompt.clone();
            workspace
                .decide_busy_update(&host.0, &prompt, true)
                .unwrap();
            stages.clear();
            let release_old_socket = if action == RepairFixtureAction::ReleaseAfterCommit {
                for expected in [
                    IdleUpdateProgress::Checking,
                    IdleUpdateProgress::Verifying,
                    IdleUpdateProgress::Stopping,
                ] {
                    let progress = Box::pin(workspace.step(&host.0)).await.unwrap();
                    assert!(
                        matches!(progress, SelectedWorkspaceProgress::Updating(stage) if stage == expected)
                    );
                    assert!(workspace.client().is_none());
                    stages.push(expected);
                }
                tokio::select! {
                    progress = Box::pin(workspace.step(&host.0)) => {
                        panic!("repair advanced before the old runtime released its socket: {progress:?}");
                    }
                    committed = commit_acknowledged => committed.unwrap(),
                }
                assert!(paths.socket().exists());
                assert!(workspace.client().is_none());
                release_old_socket.send(()).unwrap();
                for expected in [
                    IdleUpdateProgress::Launching,
                    IdleUpdateProgress::Synchronizing,
                ] {
                    let progress = Box::pin(workspace.step(&host.0)).await.unwrap();
                    assert!(
                        matches!(progress, SelectedWorkspaceProgress::Updating(stage) if stage == expected)
                    );
                    assert!(workspace.client().is_none());
                    stages.push(expected);
                }
                None
            } else {
                Some(release_old_socket)
            };
            let result = Box::pin(automatic_update_result(
                &mut workspace,
                &host.0,
                &mut stages,
            ))
            .await;
            assert!(workspace.busy_update_prompt().is_none());
            let client = workspace.client_mut().unwrap();
            if action == RepairFixtureAction::StallAfterCommit {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                assert_eq!(error.to_string(), "old runtime release deadline");
                assert_eq!(
                    stages,
                    [
                        IdleUpdateProgress::Checking,
                        IdleUpdateProgress::Verifying,
                        IdleUpdateProgress::Stopping,
                    ]
                );
                assert!(paths.socket().exists());
                assert!(client.session().core().projection().is_none());
                release_old_socket.unwrap().send(()).unwrap();
            } else {
                assert_eq!(result.unwrap(), Some(IdleUpdateResult::Updated));
                assert_eq!(
                    stages,
                    [
                        IdleUpdateProgress::Checking,
                        IdleUpdateProgress::Verifying,
                        IdleUpdateProgress::Stopping,
                        IdleUpdateProgress::Launching,
                        IdleUpdateProgress::Synchronizing,
                    ]
                );
                assert_eq!(client.session().peer_version(), Some(&target));
                let confirmed = client.session().core().projection().unwrap().confirmed();
                assert_ne!(confirmed.epoch, old_epoch);
                live(client).await;
                client.stop();
                client.persist().await.unwrap();
            }
            assert_eq!(readiness.await.unwrap(), 2);
        }
        drop(workspace);
        if matches!(
            action,
            RepairFixtureAction::Confirm | RepairFixtureAction::ReleaseAfterCommit
        ) {
            wait_for_runtime_reaping(&host.0).await;
        }
        assert!(host.0.finish_exit().await.unwrap().is_empty());
    }));
}
