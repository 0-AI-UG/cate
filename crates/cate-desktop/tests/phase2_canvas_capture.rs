#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_protocol::{
    ClientDeclaration, ClientFeature, Message, Reply, RpcMethod, VersionInfo,
    presence_rpc::{Poll, PresencePollRequest},
};
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};
use tokio::time::{Duration, Instant, sleep, timeout};

#[test]
#[ignore = "spawned only inside the private native Canvas capture fixture"]
fn read_private_canvas_capture_presence() {
    let workspace = PathBuf::from(
        std::env::var_os("CATE_CAPTURE_PRESENCE_WORKSPACE")
            .expect("inject private fixture workspace"),
    )
    .canonicalize()
    .unwrap();
    assert_eq!(workspace.file_name().unwrap(), "Canvas Fixture");
    let data = DataPaths::new(&workspace.parent().unwrap().join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(8), async {
                let stream = connect_local(&paths.socket()).await.unwrap();
                let connection = NegotiatedConnection::connect_client(
                    stream,
                    VersionInfo::default(),
                    ClientDeclaration {
                        public_key: vec![93, 82],
                        name: "private Canvas capability observer".into(),
                        features: Vec::new(),
                    },
                    Instant::now() + Duration::from_secs(3),
                )
                .await
                .unwrap();
                let (mut reader, mut writer) = connection.into_parts();
                for id in 1..=20 {
                    let request = Poll::request(id, &PresencePollRequest { after: None }).unwrap();
                    writer.enqueue(&Frame::Control(request)).unwrap();
                    writer.flush().await.unwrap();
                    let Some(Frame::Control(Message::Response {
                        id: reply_id,
                        reply: Reply::Ok(value),
                    })) = reader.next_frame().await.unwrap()
                    else {
                        panic!("private runtime refused the desktop presence poll");
                    };
                    assert_eq!(reply_id, id);
                    let presence = Poll::decode_output(value).unwrap();
                    if let Some(desktop) = presence
                        .entries
                        .into_iter()
                        .find(|entry| entry.name == "Cate Desktop")
                    {
                        println!(
                            "canvas-capture-features:{}",
                            serde_json::to_string(&desktop.features).unwrap()
                        );
                        return;
                    }
                    sleep(Duration::from_millis(250)).await;
                }
                panic!("private runtime did not observe the mounted Cate Desktop");
            })
            .await
            .expect("private Canvas presence timed out");
        });
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CanvasCapture {
    desktop_features: Vec<ClientFeature>,
    canvas_zoom_verified: bool,
    canvas_capture_controls: Vec<String>,
    recent_shelf: Vec<String>,
    annotation_controls: Vec<String>,
    ordinary_png_ready: bool,
    png_unchanged: bool,
}

fn native_shell_observation<T: serde::de::DeserializeOwned>(app: &str, mode: &str) -> T {
    let xtask = std::env::var_os("CATE_NATIVE_FIXTURE_XTASK")
        .expect("inject the native fixture xtask executable");
    let application = std::env::var_os(app).expect("inject the signed private desktop fixture");
    let output = Command::new(xtask)
        .args(["test-native", "--desktop-shell"])
        .arg(application)
        .env(mode, std::env::current_exe().unwrap())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "signed desktop fixture failed:\n{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Native window evidence in "))
        .expect("native runner did not report its evidence directory");
    println!("{report}");
    let evidence = fs::read_to_string(Path::new(report).join("desktop-shell.json")).unwrap();
    serde_json::from_str(evidence.lines().last().unwrap()).unwrap()
}

fn native_capture() -> &'static CanvasCapture {
    static OBSERVATION: OnceLock<CanvasCapture> = OnceLock::new();
    OBSERVATION.get_or_init(|| {
        let result: CanvasCapture = native_shell_observation(
            "CATE_NATIVE_FIXTURE_CAPTURE_APP",
            "CATE_NATIVE_FIXTURE_CANVAS_CAPTURE",
        );
        println!("{result:?}");
        assert!(result.canvas_zoom_verified && result.ordinary_png_ready && result.png_unchanged);
        result
    })
}

#[test]
#[ignore = "gap: markdown-copy-completion-feedback"]
fn mounted_markdown_copy_reports_completion_after_writing_the_exact_fence() {
    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct MarkdownCopy {
        exact_clipboard_bytes: bool,
        copy_completion_feedback: bool,
    }

    let receipt: MarkdownCopy = native_shell_observation(
        "CATE_NATIVE_FIXTURE_MARKDOWN_APP",
        "CATE_NATIVE_FIXTURE_MARKDOWN_COPY_FEEDBACK",
    );
    assert!(receipt.exact_clipboard_bytes && receipt.copy_completion_feedback);
}

#[test]
#[ignore = "gap: markdown-copy-control-without-clipboard-capability"]
fn mounted_markdown_omits_copy_when_the_desktop_has_no_clipboard_capability() {
    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct MarkdownControls {
        desktop_features: Vec<ClientFeature>,
        code_block_visible: bool,
        copy_code_present: bool,
    }

    let receipt: MarkdownControls = native_shell_observation(
        "CATE_NATIVE_FIXTURE_MARKDOWN_APP",
        "CATE_NATIVE_FIXTURE_MARKDOWN_CLIPBOARD",
    );
    assert!(receipt.code_block_visible, "{receipt:?}");
    assert!(
        !receipt.desktop_features.contains(&ClientFeature::Clipboard),
        "this probe requires a desktop witness without Clipboard: {receipt:?}"
    );
    assert!(
        !receipt.copy_code_present,
        "an ordinary mounted fence must omit Copy on a client that did not declare Clipboard: {receipt:?}"
    );
}

#[test]
#[ignore = "requires a signed private desktop fixture and the macOS console"]
fn mounted_canvas_omits_recent_screenshots_without_the_capture_capability() {
    let observed = native_capture();
    assert!(
        !observed
            .desktop_features
            .contains(&ClientFeature::ScreenCapture)
    );
    assert!(observed.recent_shelf.is_empty());
}

#[test]
#[ignore = "gap: canvas-native-capture-entrypoint"]
fn mounted_canvas_exposes_capture_and_a_shared_recent_screenshot_shelf() {
    let observed = native_capture();
    assert!(
        observed
            .desktop_features
            .contains(&ClientFeature::ScreenCapture)
            && !observed.canvas_capture_controls.is_empty()
            && !observed.recent_shelf.is_empty(),
        "the mounted desktop must advertise screenCapture and expose a Canvas capture action and recent shelf"
    );
}

#[test]
#[ignore = "gap: canvas-native-screenshot-annotation"]
fn mounted_canvas_can_open_screenshot_annotation_tools_for_a_workspace_png() {
    let observed = native_capture();
    assert!(
        !observed.annotation_controls.is_empty(),
        "the admitted PNG opens in the native image viewer, but Canvas needs an entry point for screenshot comments and drawing"
    );
}
