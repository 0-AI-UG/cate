#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_foundation::SigningKey;
use cate_test_support::TestRun;
use std::{
    fs, io,
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
};

fn run_startup_probe(
    fixture: &TestRun,
    capture_port: Option<u16>,
    probe_mode: Option<&str>,
) -> serde_json::Value {
    static CONSOLE_PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _console = CONSOLE_PROBE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let bundle = PathBuf::from(
        std::env::var_os("CATE_TEST_SIGNED_DESKTOP")
            .expect("set CATE_TEST_SIGNED_DESKTOP to a signed Cate .app"),
    );
    let bundle = bundle.canonicalize().unwrap();
    let signed = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&bundle)
        .status()
        .unwrap();
    assert!(
        signed.success(),
        "signed desktop bundle verification failed"
    );
    let desktop = bundle.join("Contents/MacOS/cate-desktop");
    assert!(desktop.is_file());

    let key = fixture.root().join("release-key.spki");
    let (release_signer, _) = SigningKey::generate().unwrap();
    fs::write(&key, release_signer.public_key()).unwrap();
    let probe = fixture.root().join("startup-performance");
    let compiled = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(fixture.root().join("modules"))
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/startup_performance.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "native startup probe did not compile: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let mut command = Command::new(probe);
    command
        .arg(desktop)
        .arg(fixture.root())
        .arg(key)
        .env_remove("CATE_FIXTURE_STARTUP_CAPTURE_PORT")
        .env_remove("CATE_FIXTURE_STARTUP_SINGLE_JOIN");
    if let Some(probe_mode) = probe_mode {
        command.env(probe_mode, "1");
    }
    if let Some(port) = capture_port {
        command.env("CATE_FIXTURE_STARTUP_CAPTURE_PORT", port.to_string());
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "native startup probe failed: {}{}",
        String::from_utf8_lossy(&result.stderr),
        fs::read_to_string(fixture.root().join("desktop.log")).unwrap_or_default()
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
#[ignore = "requires a signed development bundle and the native console lock"]
fn signed_development_startup_leaves_the_legacy_usage_queue_untouched() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data = fixture.root().join("data");
    fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
    let pending = data.join("pending-events.jsonl");
    let obsolete = b"{\"app\":\"cate\",\"event_name\":\"app_start\",\"props\":{}}\n";
    fs::write(&pending, obsolete).unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let control = TcpStream::connect(address).unwrap();
    let (observed, peer) = listener.accept().unwrap();
    assert_eq!(peer, control.local_addr().unwrap());
    drop((observed, control));
    listener.set_nonblocking(true).unwrap();

    let evidence = run_startup_probe(&fixture, Some(address.port()), None);
    assert_eq!(evidence["welcomeRespondedToActions"], true);
    assert_eq!(evidence["isolatedUsageSink"], true);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(fs::read(&pending).unwrap(), obsolete);
    println!(
        "signed development Welcome completed with no private capture connections and the queue bytes unchanged"
    );
}

fn startup_usage_state(
    previous: Option<serde_json::Value>,
    install_id_preexisted: bool,
) -> Option<serde_json::Value> {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let data = fixture.root().join("data");
    fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
    let state = data.join("analytics-state.json");
    if let Some(previous) = previous {
        fs::write(&state, serde_json::to_vec(&previous).unwrap()).unwrap();
    }
    if install_id_preexisted {
        fs::write(
            data.join("install-id"),
            b"5bf17b95-21a6-42f3-8153-5fc20ff3fa85",
        )
        .unwrap();
    }
    let endpoint = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let evidence = run_startup_probe(&fixture, Some(endpoint.local_addr().unwrap().port()), None);
    assert_eq!(evidence["welcomeRespondedToActions"], true);
    assert_eq!(evidence["isolatedUsageSink"], true);
    match fs::read(state) {
        Ok(data) => Some(serde_json::from_slice(&data).unwrap()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => panic!("reading the private analytics state: {error}"),
    }
}

#[test]
#[ignore = "gap: desktop-usage-first-launch-version"]
fn signed_first_launch_persists_the_current_version_in_usage_state() {
    let state = startup_usage_state(None, false);
    assert_eq!(
        state,
        Some(serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION})),
        "interactive native first launch did not record its version"
    );
}

#[test]
#[ignore = "gap: desktop-usage-upgrade-version"]
fn signed_upgrade_advances_usage_version_and_preserves_unrelated_state() {
    let state = startup_usage_state(
        Some(serde_json::json!({"lastSeenVersion": "1.0.0", "futureField": "preserve me"})),
        true,
    );
    assert_eq!(
        state,
        Some(
            serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION, "futureField": "preserve me"})
        ),
        "interactive native upgrade did not replace the prior version"
    );
}

#[test]
#[ignore = "gap: desktop-usage-downgrade-version"]
fn signed_downgrade_advances_usage_state_to_the_native_version() {
    let state = startup_usage_state(Some(serde_json::json!({"lastSeenVersion": "99.0.0"})), true);
    assert_eq!(
        state,
        Some(serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION})),
        "interactive native downgrade did not replace the prior version"
    );
}

#[test]
#[ignore = "gap: desktop-usage-census-backfill"]
fn signed_previously_silent_install_persists_its_census_with_unrelated_state() {
    let state = startup_usage_state(
        Some(
            serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION, "futureField": "keep"}),
        ),
        false,
    );
    assert_eq!(
        state,
        Some(
            serde_json::json!({"lastSeenVersion": cate_model::PRODUCT_VERSION, "futureField": "keep", "censusSent": true})
        ),
        "the previously silent install was never marked for census backfill"
    );
}

#[test]
#[ignore = "gap: empty-welcome-opens-one-join-surface"]
fn the_empty_welcome_picker_opens_one_join_form_in_the_same_window() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let evidence = run_startup_probe(&fixture, None, Some("CATE_FIXTURE_STARTUP_SINGLE_JOIN"));
    assert_eq!(evidence["singleJoinForm"], true);
}
