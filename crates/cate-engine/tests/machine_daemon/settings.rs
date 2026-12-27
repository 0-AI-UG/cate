//! The computer's settings: one file, read by every workspace open on it.
use super::*;
use cate_protocol::{
    notification_rpc::{self as notification, WorkspaceWarning},
    runtime_rpc::{self as runtime, MachineSettingChange, MachineSettingsFeed},
};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;

async fn value<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    peer: &mut Peer<S>,
    key: &str,
) -> Value {
    let MachineSettingsFeed::Snapshot { values, .. } =
        peer.call::<runtime::MachineSettings>(&()).await
    else {
        panic!("not a snapshot")
    };
    values[key].clone()
}

fn change(key: &str, value: Value) -> MachineSettingChange {
    MachineSettingChange {
        key: key.into(),
        value,
    }
}

#[test]
fn every_workspace_and_the_machine_read_one_settings_file() {
    run(async {
        let mut machine = Machine::new();
        let (app, lib) = (machine.folder("app"), machine.folder("lib"));
        machine.start();
        let mut control = machine.control().await;
        let app = control.add(&app).await;
        let lib = control.add(&lib).await;
        let mut first = machine.workspace(&app, 2).await.unwrap();
        let mut second = machine.workspace(&lib, 3).await.unwrap();

        first
            .call::<runtime::SetMachineSetting>(&change("defaultShellPath", json!("/bin/a")))
            .await;
        assert_eq!(value(&mut second, "defaultShellPath").await, "/bin/a");
        control
            .call::<runtime::SetMachineSetting>(&change("cliEnabled", json!(false)))
            .await;
        assert_eq!(value(&mut first, "cliEnabled").await, false);

        let file = machine.data().join("machine/settings.json");
        let stored: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!(stored["defaultShellPath"], "/bin/a");
        assert_eq!(stored["cliEnabled"], false);
        // Network access has an owner of its own.
        assert_eq!(
            control
                .error::<runtime::SetMachineSetting>(&change("runtimeNetwork", json!("off")))
                .await,
            RpcErrorCode::InvalidRequest
        );
        machine.stop().await;
    });
}

#[test]
fn an_unreadable_settings_file_is_told_of_in_one_workspace() {
    run(async {
        let mut machine = Machine::new();
        let (app, lib) = (machine.folder("app"), machine.folder("lib"));
        let directory = machine.data().join("machine");
        for made in [&machine.data(), &directory] {
            std::fs::create_dir(made).unwrap();
            std::fs::set_permissions(made, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let file = directory.join("settings.json");
        std::fs::write(&file, "{not json").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        machine.start();
        let mut control = machine.control().await;
        let app = control.add(&app).await;
        let lib = control.add(&lib).await;
        let mut first = machine.workspace(&app, 2).await.unwrap();
        let mut second = machine.workspace(&lib, 3).await.unwrap();

        let told = |feed: notification::NotificationSnapshot| {
            feed.warnings
                .contains(&WorkspaceWarning::SettingsQuarantined)
        };
        assert!(told(
            first
                .call::<notification::Poll>(&notification::PollRequest { after: None })
                .await
        ));
        assert!(!told(
            second
                .call::<notification::Poll>(&notification::PollRequest { after: None })
                .await
        ));
        machine.stop().await;
    });
}
