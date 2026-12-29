//! Access from anywhere. The service, each runtime and each app are processes
//! of their own, all on this Mac.

use super::{App, Duration, MouseButton, artifact, fs};
use cate_test_support::FixtureProcess;
use std::{os::unix::fs::DirBuilderExt, path::Path, process::Command};

/// The service, stopped with the test.
struct Service {
    process: FixtureProcess,
    command: Command,
    address: String,
}

impl Service {
    fn start(root: &Path) -> Self {
        let data = root.join("connect");
        fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
        let mut command = Command::new(artifact("CATE_E2E_CONNECT"));
        command
            .env_clear()
            .env("CATE_CONNECT_DATA_DIR", data)
            .env("CATE_CONNECT_HOST", "127.0.0.1")
            .env("CATE_CONNECT_HTTP_PORT", "0")
            .env("CATE_CONNECT_RENDEZVOUS_PORT", "0")
            .env("CATE_CONNECT_RELAY_PORT", "0")
            .arg("--ready");
        let mut process = FixtureProcess::spawn(&mut command).unwrap();
        let address = Self::address(&mut process);
        // Started again it is found at the same place.
        let ports = address.rsplit_once(':').unwrap().1.split_once(',').unwrap();
        command
            .env("CATE_CONNECT_RENDEZVOUS_PORT", ports.0)
            .env("CATE_CONNECT_RELAY_PORT", ports.1);
        Self {
            process,
            command,
            address,
        }
    }

    fn address(process: &mut FixtureProcess) -> String {
        let ready = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(process.read_json(""))
            .unwrap();
        ready["service"].as_str().unwrap().to_owned()
    }

    fn stop(&mut self) {
        self.process.kill().unwrap();
    }

    /// As after a crash: it knows its own key and nobody else.
    fn start_again(&mut self) {
        self.process = FixtureProcess::spawn(&mut self.command).unwrap();
        assert_eq!(Self::address(&mut self.process), self.address);
    }
}

/// Opens a trusted workspace whose daemon and app know the service, so
/// `cate serve` and the app serve the same workspace.
fn start(name: &'static str) -> (App, Service) {
    let mut service = None;
    let app = App::start_prepared(name, None, |root, serve| {
        let started = Service::start(root);
        fs::write(root.join("connect-service"), &started.address).unwrap();
        serve
            .env("CATE_CONNECT_SERVICE", &started.address)
            // Nobody answers at the second address: no direct path leads here.
            .env("CATE_ENGINE_CONNECT_ADDRESSES", "127.0.0.1,127.0.0.2");
        service = Some(started);
    });
    (app, service.unwrap())
}

/// Shares the project as `cate serve --connect` does on a machine without a
/// desktop; the code for another device.
fn serve(app: &App) -> String {
    let root = app.fixture.root();
    let served = Command::new(artifact("CATE_E2E_CLI"))
        .arg("serve")
        .arg(app.project())
        .args(["--connect", "--json"])
        .env_clear()
        .env("HOME", root.join("home"))
        .env("CATE_DESKTOP_DATA_ROOT", root)
        .output()
        .unwrap();
    let problem = String::from_utf8_lossy(&served.stderr);
    assert!(served.status.success() && problem.is_empty(), "{problem}");
    let pairing: serde_json::Value = serde_json::from_slice(&served.stdout).unwrap();
    pairing["code"].as_str().unwrap().to_owned()
}

/// Types into the shown Editor until this file has the text, as a person does
/// who was cut off for a moment.
fn save(app: &mut App, file: &Path, text: &str) {
    app.wait_within(Duration::from_secs(60), "the saved text", |app| {
        if !fs::read_to_string(file).unwrap().contains(text) {
            if !app.texts("File contents").is_empty() && app.texts(text).is_empty() {
                app.text(text);
            }
            app.key("cmd-s");
            std::thread::sleep(Duration::from_millis(300));
        }
        fs::read_to_string(file)
            .unwrap()
            .contains(text)
            .then_some(())
    });
}

#[test]
fn another_computer_joins_works_and_is_removed_through_the_service() {
    let (mut host, mut service) = start("connect-host");
    fs::write(host.project().join("notes.txt"), "end\n").unwrap();
    let code = serve(&host);
    let mut guest = App::launch_prepared("connect-guest", &[], None, &[], false, |root, _| {
        fs::write(root.join("connect-service"), &service.address).unwrap();
    });
    guest.show_welcome();
    guest.pair(&code);
    let row = guest.wait_within(Duration::from_secs(30), "the host's workspace", |app| {
        let elements = app.elements();
        elements
            .into_iter()
            .find(|it| it.role == "AXButton" && it.label.starts_with("Direct workspace"))
    });
    guest.press_at(MouseButton::Left, row.center());
    guest.wait_within(Duration::from_secs(30), "the joined workspace", |app| {
        app.find("AXGroup", "Open a surface")
    });
    // The guest keeps the computer in its list, with what it says it has.
    let kept = guest.fixture.root().join("device/computers.json");
    guest.wait_for("the computer in the list", |_| {
        let list: serde_json::Value = serde_json::from_slice(&fs::read(&kept).ok()?).ok()?;
        let computers = list["computers"].as_array()?;
        computers
            .iter()
            .find(|one| one["target"]["kind"] == "paired")
            .and_then(|one| one["workspaces"].as_array()?.first().cloned())
    });

    // Its terminal runs on the other machine.
    guest.click("AXButton", "Terminal");
    guest.click("AXButton", "Focus terminal");
    let typed = host.project().join("typed.txt");
    guest.wait_for("the program on the other machine", |app| {
        app.text("echo afar > typed.txt\n");
        std::thread::sleep(Duration::from_millis(300));
        fs::read_to_string(&typed)
            .is_ok_and(|text| text == "afar\n")
            .then_some(())
    });

    guest.click("AXButton", "New Tab");
    guest.edit_notes();
    let notes = host.project().join("notes.txt");
    save(&mut guest, &notes, "from afar");

    // Without the service the guest is cut off. It comes back by itself.
    service.stop();
    guest.wait_for("the connection to end", |app| {
        (!app.texts("econnecting").is_empty()).then_some(())
    });
    guest.key("cmd-shift-s");
    guest.wait_for("the share dialog", |app| {
        let mut shown = app.elements().into_iter();
        shown.find(|it| it.role == "AXWindow" && it.label.starts_with("Share "))
    });
    guest.picture("share-not-connected.png");
    guest.key("escape");
    service.start_again();
    save(&mut guest, &notes, "again");

    // The host sees the device and removes it.
    host.click("AXButton", "Shared from anywhere. Connected: Cate Desktop");
    let remove = host.wait_for("the paired device", |app| {
        let elements = app.elements();
        let device = elements.windows(2).find(|pair| {
            pair[1].label == "Remove Cate Desktop" && pair[0].help.starts_with("Paired")
        })?;
        Some(device[1].clone())
    });
    host.picture("share-devices.png");
    host.press_at(super::MouseButton::Left, remove.center());
    host.wait_element("AXButton", "Cancel");
    host.picture("share-remove.png");
    host.click("AXButton", "Remove");
    guest.wait_text_within(
        Duration::from_secs(60),
        "Its machine is asleep or off, or shares on its own network only.",
    );
}

#[test]
fn a_workspace_is_shared_with_anywhere_in_the_share_dialog() {
    let (mut app, mut service) = start("connect-share");
    app.click("AXButton", "Share this computer");
    app.wait_element("AXButton", "Anywhere");
    app.picture("share-off.png");
    app.click("AXButton", "Anywhere");
    app.wait_for("the footer to follow", |app| {
        app.find("AXButton", "Shared from anywhere")
    });
    app.picture("share-anywhere.png");
    app.click("AXButton", "Pair a device");
    app.wait_element("AXImage", "Pairing QR code");
    app.picture("share-code.png");
    app.key("escape");
    app.wait_element("AXButton", "Shared from anywhere");

    app.click("AXButton", "Shared from anywhere");
    service.stop();
    let unreachable = "Cate Connect is unreachable. Check your internet connection.";
    app.wait_text_within(Duration::from_secs(45), unreachable);
    app.picture("share-unreachable.png");
    service.start_again();
    app.wait_within(Duration::from_secs(45), "the service again", |app| {
        app.texts(unreachable).is_empty().then_some(())
    });

    // Narrower access asks first, and says whom it cuts off.
    app.click("AXButton", "Nearby");
    app.wait_text_shown("Paired devices that are not on the same network disconnect, this one too if it reaches the computer that way. Only someone on that computer can turn network access back on. Continue?");
    app.picture("share-narrowing.png");
    app.click("AXButton", "Cancel");
    app.click("AXButton", "Off");
    app.click("AXButton", "Continue");
    app.key("escape");
    app.wait_element("AXButton", "Share this computer");
}

#[test]
fn without_a_service_share_offers_only_what_works() {
    let mut app = App::start_prepared("share-nearby", None, |root, _| {
        // Nothing here is reachable from the network.
        let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let bind = free.local_addr().unwrap().to_string();
        fs::write(root.join("nearby-bind"), bind).unwrap();
    });
    app.click("AXButton", "Share this computer");
    app.wait_element("AXButton", "Nearby");
    app.click("AXButton", "Pair a device");
    app.wait_text_shown("Type the code in Connect to a Computer on another computer");
    app.wait_element("AXButton", "Copy pairing code");
    app.picture("share-nearby.png");
    assert!(app.find("AXButton", "Anywhere").is_none());
    assert!(app.find("AXButton", "Use Anywhere").is_none());
    assert!(app.find("AXImage", "Pairing QR code").is_none());
}
