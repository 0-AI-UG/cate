//! What only two published versions can show: the signed app named by
//! `CATE_E2E_SIGNED_APP` replaced by the newest one on GitHub.
use super::*;
use std::process::Stdio;

fn version(app: &Path) -> String {
    let plist = app.join("Contents/Info");
    let read = run(Command::new("/usr/bin/defaults")
        .arg("read")
        .arg(plist)
        .arg("CFBundleShortVersionString"));
    String::from_utf8(read.stdout).unwrap().trim().to_owned()
}

fn running(app: &Path) -> bool {
    let found = Command::new("/usr/bin/pgrep")
        .arg("-f")
        .arg(app.join(EXECUTABLE))
        .output()
        .unwrap();
    found.status.success()
}

async fn until(what: &str, seconds: u64, done: impl Fn() -> bool) {
    timeout(Duration::from_secs(seconds), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never saw: {what}"));
}

/// Ends the app and the engine started from this folder, however it ends.
struct Started(PathBuf);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/pkill")
            .arg("-f")
            .arg(&self.0)
            .status();
    }
}

/// Run it with a `HOME` of its own: the started apps take it over.
#[tokio::test]
#[ignore = "needs a signed app older than the published one, named by CATE_E2E_SIGNED_APP"]
async fn a_signed_app_becomes_the_newest_published_one() {
    let signed = PathBuf::from(std::env::var_os("CATE_E2E_SIGNED_APP").expect("a signed app"));
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let _started = Started(root.clone());
    let [applications, project] = ["Applications", "project"].map(|name| root.join(name));
    let data = root.join("data");
    prepare_private_directory(&data).unwrap();
    fs::create_dir(&project).unwrap();
    fs::create_dir(&applications).unwrap();
    fs::set_permissions(&applications, Permissions::from_mode(0o775)).unwrap();
    let app = applications.join("Cate Beta.app");
    run(Command::new("/bin/cp").arg("-cR").arg(&signed).arg(&app));
    let before = version(&app);

    // The old version has a workspace open, then quits.
    let mut old = Command::new(app.join(EXECUTABLE))
        .env("CATE_DESKTOP_DATA_ROOT", &data)
        .arg("--workspace")
        .arg(&project)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let listed = || {
        fs::read_to_string(data.join("machine/workspaces.json"))
            .is_ok_and(|list| list.contains("/project"))
    };
    until("the workspace of the old version", 60, listed).await;
    run(Command::new("/bin/kill").arg(old.id().to_string()));
    old.wait().unwrap();

    let [manifest, signature] = cate_foundation::app_feed_names("aarch64-apple-darwin");
    let release_key = app.join("Contents/Resources/engine/release-key.spki");
    let mut updates = DesktopAppUpdates::new(DesktopAppUpdateConfig {
        app: app.clone(),
        state: data.join("app-updates"),
        channel: EngineReleaseChannel::Beta,
        manifest_url: cate_foundation::app_download_url(&manifest),
        signature_url: cate_foundation::app_download_url(&signature),
        feed_key: release_key.clone(),
        transfer_executable: "/usr/bin/curl".into(),
        interval: Duration::from_secs(60),
        timeout: Duration::from_secs(1800),
    })
    .unwrap();
    updates.step().await.unwrap();
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    let activated = updates
        .take_restart()
        .unwrap()
        .activate(&data, &data.join("engines"), &release_key)
        .await
        .unwrap();
    let outcome = serde_json::to_string(&activated).unwrap();
    assert_eq!(activated.phase, updater::Phase::Accepted, "{outcome}");
    let after = version(&app);
    println!("{before} became {after}: {outcome}");
    assert_ne!(after, before);
    assert_eq!(names(&applications), ["Cate Beta.app"]);

    // It stays up with the workspace, and clears the old version away.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(running(&app));
    assert!(listed());
    until("the old version removed", 60, || {
        !data.join("app-updates/Cate Beta-next.app").exists()
    })
    .await;
}
