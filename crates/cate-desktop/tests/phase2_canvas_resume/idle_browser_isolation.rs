use super::run;
use cate_client::DocumentConnectionState;
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::WorkspacePaths;
use cate_model::{
    Batch, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect,
};
use cate_protocol::ClientDeclaration;
use std::{
    error::Error,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};

const DOCUMENT: &str = r#"<!doctype html><meta charset="utf-8"><title>Canvas Browser tiles</title>
<link rel="icon" href="data:,">
<style>
body { margin: 0; background: #172334; }
aside { position: sticky; z-index: 1; top: 0; height: 24vh; background: #1f80dc; }
aside span { position: absolute; inset: 0 0 0 77%; background: #ddb723; }
.tile { display:inline-block; width:30px; height:25px; margin:2px; border-radius:5px; background:linear-gradient(35deg,#48a,#e67); box-shadow:0 0 8px #689; }
</style>
<aside><span></span></aside><main id="tiles"></main>
<script>
const tiles = document.getElementById('tiles');
tiles.innerHTML = '<div class="tile"></div>'.repeat(8000);
const width = tiles.offsetWidth;
if (width > 0 && tiles.children.length === 8000) fetch('/ready-8000');
</script>"#;

pub(super) struct Origin {
    pub(super) address: String,
    task: JoinHandle<()>,
}

impl Origin {
    pub(super) async fn start(root: PathBuf) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}/canvas-isolation", listener.local_addr()?);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                if let Err(error) = Self::request(stream, &root).await
                    && error.kind() != io::ErrorKind::ConnectionReset
                {
                    eprintln!("private Browser origin: {error}");
                }
            }
        });
        Ok(Self { address, task })
    }

    async fn request(mut stream: TcpStream, root: &std::path::Path) -> io::Result<()> {
        let mut bytes = Vec::new();
        let mut chunk = [0; 512];
        while bytes.len() < 4096 && !bytes.windows(4).any(|end| end == b"\r\n\r\n") {
            let length = stream.read(&mut chunk).await?;
            if length == 0 {
                return Ok(());
            }
            bytes.extend_from_slice(&chunk[..length]);
        }
        let request = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
        let (status, kind, body) = match request.lines().next() {
            Some("GET /canvas-isolation HTTP/1.1") => {
                ("200 OK", "text/html; charset=utf-8", DOCUMENT)
            }
            Some("GET /ready-8000 HTTP/1.1") => {
                tokio::fs::write(root.join("canvas-browser-ready"), b"8000").await?;
                ("200 OK", "text/plain", "ready")
            }
            _ => ("404 Not Found", "text/plain", "fixture route not found"),
        };
        let headers = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.shutdown().await
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) async fn mount_when_requested(
    paths: &WorkspacePaths,
    root: &Path,
    address: &str,
) -> Result<(), Box<dyn Error>> {
    timeout(Duration::from_secs(30), async {
        while !root.join("show-canvas-browser").try_exists()? {
            sleep(Duration::from_millis(10)).await;
        }
        let mut client =
            LocalDocumentSession::new(ClientId::new("canvas-browser-mounter").unwrap());
        client
            .connect(
                &paths.socket(),
                ClientDeclaration {
                    public_key: vec![93; 32],
                    name: "Canvas Browser fixture".into(),
                    features: vec!["canvas".into()],
                },
            )
            .await?;
        while client.core().state() != DocumentConnectionState::Live {
            client.step().await?;
        }
        let panel = PanelId::new("canvas-browser-isolation").unwrap();
        client.submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Canvas Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("url".into(), serde_json::json!(address))].into(),
                },
                target: PlacementTarget::CanvasNode {
                    canvas: CanvasId::new("fixture-canvas").unwrap(),
                    node: NodeId::new("canvas-browser-isolation").unwrap(),
                    stack: DockId::new("canvas-browser-isolation").unwrap(),
                    rect: Rect {
                        x: 1040.0,
                        y: 260.0,
                        width: 1100.0,
                        height: 800.0,
                    },
                },
            }],
            discard: Default::default(),
        })?;
        while !client
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document
            .panels
            .contains_key(&panel)
        {
            client.step().await?;
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn first_physical_pan_presents_after_focused_idle_with_and_without_a_mounted_browser() {
    let result = run("browser-isolation", 4).await;
    assert_eq!(result["browserDOMTiles"], 8000);
    assert_eq!(result["browserPainted"], true);
    let samples = result["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    for (sample, delta) in samples.iter().zip([-24, 24]) {
        assert_eq!(sample["inputCount"], 1);
        assert_eq!(sample["deltaY"], delta);
        assert!(sample["focusedIdleMs"].as_f64().unwrap() >= 5000.0);
        assert!(sample["inputToPresentedAnchorMs"].as_f64().unwrap() >= 0.0);
    }
}
