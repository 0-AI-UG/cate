#![cfg(unix)]

use cate_desktop::BrowserHost;
use cate_foundation::prepare_private_directory;
use cate_protocol::browser_host::{PdfMime, RendererStatus};
use cate_test_support::TestRun;
use std::{
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, ReadBuf},
    sync::Notify,
    time::timeout,
};

fn artifact(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("missing {name}")))
        .canonicalize()
        .unwrap()
}

async fn launch(executable: &Path, profile: &Path, assets: &Path) -> BrowserHost {
    BrowserHost::start_pdf(executable, profile, assets)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires CATE_TEST_BROWSER_HOST and CATE_TEST_PDF_STAGE"]
async fn desktop_launcher_streams_pdf_resources_from_only_the_current_capture() {
    let fixture = TestRun::new().unwrap();
    let profile = fixture.root().join("pdf-profile");
    prepare_private_directory(&profile).unwrap();
    let executable = artifact("CATE_TEST_BROWSER_HOST");
    let assets = artifact("CATE_TEST_PDF_STAGE");
    let mut host = launch(&executable, &profile, &assets).await;
    assert_eq!(
        host.renderer_status().await.unwrap(),
        RendererStatus::Unavailable
    );

    let snapshot = b"%PDF-1.4\nprivate sample";
    let mut source = [snapshot.as_slice(), b"unadmitted trailing bytes"].concat();
    let mut input = source.as_slice();
    let origin = host
        .open_pdf(snapshot.len() as u64, &mut input)
        .await
        .unwrap();
    assert_eq!(input, b"unadmitted trailing bytes");
    source.fill(0);
    let document = host
        .read_pdf_resource(&origin, false, &origin.document_url(), 9, 150)
        .await
        .unwrap();
    assert_eq!(document.mime, PdfMime::Pdf);
    assert_eq!(document.total, snapshot.len() as u64);
    assert_eq!(document.offset, 9);
    assert_eq!(document.bytes, b"private sample");

    let viewer = host
        .read_pdf_resource(&origin, true, &origin.viewer_url(), 0, 15)
        .await
        .unwrap();
    assert_eq!(viewer.mime, PdfMime::Html);
    assert_eq!(viewer.bytes, b"<!doctype html>");
    assert!(matches!(
        host.read_pdf_resource(&origin, false, "https://example.test/resource", 0, 10).await,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert!(matches!(
        host.open_pdf(snapshot.len() as u64, snapshot.as_slice()).await,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists
    ));
    host.close_pdf(&origin).await.unwrap();

    let replacement = b"%PDF-1.7\nnew snapshot";
    let next = host
        .open_pdf(replacement.len() as u64, replacement.as_slice())
        .await
        .unwrap();
    assert!(next != origin);
    assert!(matches!(
        host.close_pdf(&origin).await,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert!(matches!(
        host.read_pdf_resource(&origin, false, &next.document_url(), 0, 10).await,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert!(matches!(
        host.read_pdf_resource(&next, false, &origin.document_url(), 0, 10).await,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert_eq!(
        host.read_pdf_resource(&next, false, &next.document_url(), 0, 150)
            .await
            .unwrap()
            .bytes,
        replacement
    );
    host.close_pdf(&next).await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "requires CATE_TEST_BROWSER_HOST and CATE_TEST_PDF_STAGE"]
async fn cancelling_a_partial_pdf_upload_retires_the_pipe_and_releases_the_profile() {
    let fixture = TestRun::new().unwrap();
    let profile = fixture.root().join("pdf-profile");
    prepare_private_directory(&profile).unwrap();
    let executable = artifact("CATE_TEST_BROWSER_HOST");
    let assets = artifact("CATE_TEST_PDF_STAGE");
    let mut host = launch(&executable, &profile, &assets).await;

    let waiting_for_bytes = Arc::new(Notify::new());
    let mut upload = Box::pin(host.open_pdf(32, StalledSnapshot(Arc::clone(&waiting_for_bytes))));
    tokio::select! {
        _ = &mut upload => panic!("partial snapshot completed"),
        result = timeout(Duration::from_secs(5), waiting_for_bytes.notified()) => result.unwrap(),
    }
    drop(upload);
    assert!(matches!(
        host.renderer_status().await,
        Err(error) if error.kind() == io::ErrorKind::NotConnected
    ));
    assert!(
        host.shutdown().await.is_err(),
        "partial frame exited unsuccessfully"
    );

    let successor = launch(&executable, &profile, &assets).await;
    successor.shutdown().await.unwrap();
}

struct StalledSnapshot(Arc<Notify>);

impl AsyncRead for StalledSnapshot {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.0.notify_one();
        Poll::Pending
    }
}
