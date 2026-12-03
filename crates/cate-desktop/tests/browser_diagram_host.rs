#![cfg(unix)]

use cate_desktop::BrowserHost;
use cate_foundation::prepare_private_directory;
use cate_protocol::browser_host::{
    DiagramKind, DiagramMime, MAX_DIAGRAM_SOURCE_BYTES, RendererStatus,
};
use cate_test_support::TestRun;
use std::{fs, io, path::PathBuf};

fn artifact(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("missing {name}")))
        .canonicalize()
        .unwrap()
}

#[tokio::test]
#[ignore = "requires CATE_TEST_BROWSER_HOST and CATE_TEST_DIAGRAM_STAGE"]
async fn desktop_diagram_host_keeps_resources_with_the_current_capture() {
    let temp = TestRun::new().unwrap();
    let profile = temp.root().join("diagram-profile");
    prepare_private_directory(&profile).unwrap();
    let executable = artifact("CATE_TEST_BROWSER_HOST");
    let stage = artifact("CATE_TEST_DIAGRAM_STAGE");
    let mut host = BrowserHost::start_diagrams(&executable, &profile, &stage)
        .await
        .unwrap();
    assert_eq!(
        host.renderer_status().await.unwrap(),
        RendererStatus::Unavailable
    );
    assert!(matches!(
        host.open_diagram(DiagramKind::Mermaid, &"x".repeat(MAX_DIAGRAM_SOURCE_BYTES as usize + 1)).await,
        Err(error) if error.kind() == io::ErrorKind::InvalidInput
    ));
    let original = "flowchart LR\nA[Start] --> B[Preview]\n";
    let mut markdown_block = original.to_owned();
    let first = host
        .open_diagram(DiagramKind::Mermaid, &markdown_block)
        .await
        .unwrap();
    markdown_block.clear();
    assert!(matches!(
        host.open_diagram(DiagramKind::MathJax, "x^2").await,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists
    ));
    let chunk = host
        .read_diagram_resource(&first, &first.source_url(), 0, 256)
        .await
        .unwrap();
    assert_eq!(chunk.mime, DiagramMime::PlainText);
    assert_eq!(chunk.offset, 0);
    assert_eq!(chunk.total, original.len() as u64);
    assert_eq!(chunk.bytes, original.as_bytes());
    for denied in [
        "https://example.test/resource".to_owned(),
        format!("{}/font/svg.js", first.as_str()),
        format!("{}/mermaid/../mermaid/mermaid.min.js", first.as_str()),
    ] {
        assert!(matches!(
            host.read_diagram_resource(&first, &denied, 0, 20).await,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied
        ));
    }
    let script = fs::read(stage.join("resources/mermaid/mermaid.min.js")).unwrap();
    let resource = host
        .read_diagram_resource(
            &first,
            &format!("{}/mermaid/mermaid.min.js", first.as_str()),
            8,
            16,
        )
        .await
        .unwrap();
    assert_eq!(resource.mime, DiagramMime::JavaScript);
    assert_eq!(resource.total, script.len() as u64);
    assert_eq!(resource.bytes, script[8..24]);
    host.close_diagram(&first).await.unwrap();

    let next = host
        .open_diagram(DiagramKind::MathJax, "x^2 + Ж")
        .await
        .unwrap();
    assert!(next != first);
    assert!(matches!(
        host.close_diagram(&first).await,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert!(matches!(
        host.read_diagram_resource(&first, &next.source_url(), 0, 256).await,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied
    ));
    assert_eq!(
        host.read_diagram_resource(&next, &next.source_url(), 0, 256)
            .await
            .unwrap()
            .bytes,
        "x^2 + Ж".as_bytes()
    );
    let glyph = "font/svg/dynamic/cyrillic.js";
    let glyph_bytes = fs::read(stage.join("resources").join(glyph)).unwrap();
    let metadata = host
        .read_diagram_resource(&next, &format!("{}/{glyph}", next.as_str()), 0, 0)
        .await
        .unwrap();
    assert_eq!(metadata.mime, DiagramMime::JavaScript);
    assert_eq!(metadata.total, glyph_bytes.len() as u64);
    assert!(metadata.bytes.is_empty());
    host.shutdown().await.unwrap();

    let mut successor = BrowserHost::start_diagrams(&executable, &profile, &stage)
        .await
        .unwrap();
    assert!(successor.close_diagram(&next).await.is_err());
    successor.shutdown().await.unwrap();
}
