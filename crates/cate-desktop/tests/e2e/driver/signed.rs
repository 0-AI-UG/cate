//! What only the app as it is published can show: its Browser under Apple's
//! hardened runtime. `CATE_E2E_SIGNED_APP` names the bundle.
use super::*;
use cate_model::{Panel, PanelId, PanelKind, PlacementTarget, WindowId};
use std::{
    collections::BTreeMap,
    io::{Read as _, Write as _},
    net::TcpListener,
    sync::mpsc,
};

/// Its script runs long enough for Chromium to compile it.
const PAGE: &str = "<h1>Signed</h1><script>let sum = 0;\
    for (let i = 0; i < 5e6; i++) sum = (sum + i) % 1000003;\
    requestAnimationFrame(() => fetch('/ran?' + sum));</script>";

/// Serves the page and tells every path asked for.
fn serve() -> (u16, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (heard, hears) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{PAGE}",
                PAGE.len()
            );
            if heard.send(path).is_err() {
                return;
            }
        }
    });
    (port, hears)
}

#[test]
#[ignore = "needs a signed app, named by CATE_E2E_SIGNED_APP"]
fn the_signed_app_runs_a_page_in_its_browser() {
    let app = PathBuf::from(std::env::var_os("CATE_E2E_SIGNED_APP").expect("CATE_E2E_SIGNED_APP"));
    let base = Path::new("/tmp").canonicalize().unwrap();
    let fixture = TestRun::new_in(&base).unwrap();
    let root = fixture.root();
    for folder in ["project", "home"] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root.join(folder))
            .unwrap();
    }
    let (port, hears) = serve();
    let mut desktop = Command::new(app.join("Contents/MacOS/cate-desktop"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("SHELL", "/bin/sh")
        .env("CATE_DESKTOP_DATA_ROOT", root)
        .arg("--workspace")
        .arg(root.join("project"))
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // It takes the engine out of the bundle and checks it first.
        let deadline = Instant::now() + Duration::from_secs(60);
        let listed = || fs::read_to_string(root.join("machine/workspaces.json"));
        while !listed().is_ok_and(|list| list.contains("/project")) {
            assert!(
                Instant::now() < deadline,
                "the app never opened the project"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        // A published app takes no word of a test, so another client of the
        // workspace trusts the project.
        as_client_deciding(root, true, async |client| {
            let fields =
                BTreeMap::from([("url".to_owned(), format!("http://127.0.0.1:{port}/").into())]);
            let panel = Panel {
                kind: PanelKind::Browser,
                title: "Browser".into(),
                canvas: None,
                worktree: None,
                fields,
            };
            client
                .submit(Batch {
                    operations: vec![Operation::CreatePanel {
                        id: PanelId::new("signed-browser").unwrap(),
                        panel,
                        target: PlacementTarget::window(WindowId::main()),
                    }],
                    discard: Default::default(),
                })
                .unwrap();
            while client.session().core().projection().unwrap().visible() != confirmed(client) {
                client.step().await.unwrap();
            }
        });
        // A window nobody can see is drawn late, and its page opens with it.
        let mut heard = Vec::new();
        while !heard.iter().any(|path: &String| path.starts_with("/ran?")) {
            match hears.recv_timeout(Duration::from_secs(120)) {
                Ok(path) => heard.push(path),
                Err(_) => panic!("the page's script never ran; asked for: {heard:?}"),
            }
        }
    }));
    let _ = desktop.kill();
    let _ = desktop.wait();
    // What it started on its own names this folder.
    let _ = Command::new("/usr/bin/pkill").arg("-f").arg(root).status();
    if let Err(failure) = outcome {
        std::panic::resume_unwind(failure);
    }
}
