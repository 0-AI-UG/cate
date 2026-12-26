//! How long a workspace of the machine stays open, and keeping the machine
//! awake (Electron `keepRunning.ts`, `lifetime.ts`, `power.ts`).
use super::*;
use cate_protocol::{
    presence_rpc::{self as presence, Attention, PresenceReport},
    runtime_rpc::{self as runtime, KeepAwake, PowerChange},
};

/// Long enough for a grace of `SHORT` to have passed several times.
const PAST: Duration = Duration::from_millis(1500);
const SHORT: Duration = Duration::from_millis(300);

async fn closed(control: &mut Peer, id: &str) {
    control.watch(id, |entry| !entry.open).await;
}

async fn location(peer: &mut Peer) {
    peer.call::<runtime::WorkspaceLocation>(&()).await;
}

async fn keep_awake(peer: &mut Peer, mode: KeepAwake) {
    let power = peer.call::<runtime::PowerStatus>(&()).await;
    peer.call::<runtime::SetKeepAwake>(&PowerChange {
        epoch: power.epoch,
        expected_revision: power.revision,
        mode,
    })
    .await;
}

#[test]
fn a_dropped_workspace_closes_after_the_grace_and_one_left_on_purpose_after_a_beat() {
    run(async {
        let mut machine = Machine::new();
        let dropped = machine.folder("dropped");
        machine.grace = SHORT;
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&dropped).await;
        let mut peer = machine.workspace(&id, 2).await.unwrap();
        location(&mut peer).await;
        sleep(PAST).await;
        assert!(control.entry(&id).await.open, "a client keeps it");
        drop(peer);
        closed(&mut control, &id).await;
        drop(control);
        machine.stop().await;

        // With the grace of a dropped connection five minutes, only leaving
        // closes it in time.
        machine.grace = Duration::from_secs(300);
        machine.start();
        let mut control = machine.control().await;
        let mut staying = machine.workspace(&id, 2).await.unwrap();
        location(&mut staying).await;
        let other = machine.folder("other");
        let other = control.add(&other).await;
        let mut left = machine.workspace(&other, 2).await.unwrap();
        left.call::<runtime::Leave>(&()).await;
        drop((staying, left));
        closed(&mut control, &other).await;
        assert!(control.entry(&id).await.open, "a dropped one waits");
        machine.stop().await;
    });
}

#[test]
fn a_server_keeps_its_workspaces_until_someone_closes_them() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.server = true;
        machine.grace = SHORT;
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        let mut peer = machine.workspace(&id, 2).await.unwrap();
        peer.call::<runtime::Leave>(&()).await;
        drop(peer);
        sleep(PAST).await;
        assert!(control.entry(&id).await.open);
        control
            .call::<rpc::Close>(&rpc::CloseWorkspace { id: id.clone() })
            .await;
        closed(&mut control, &id).await;
        machine.stop().await;
    });
}

#[test]
fn a_keep_awake_request_is_the_machines_and_holds_every_workspace() {
    run(async {
        let mut machine = Machine::new();
        let one = machine.folder("one");
        let two = machine.folder("two");
        machine.grace = SHORT;
        machine.start();
        let mut control = machine.control().await;
        let first = control.add(&one).await;
        let second = control.add(&two).await;
        let mut one = machine.workspace(&first, 2).await.unwrap();
        let mut two = machine.workspace(&second, 2).await.unwrap();
        location(&mut one).await;
        assert_eq!(
            machine.kept_awake(),
            0,
            "nothing is done and nobody is there"
        );

        keep_awake(&mut one, KeepAwake::UntilStopped).await;
        let seen = two.call::<runtime::PowerStatus>(&()).await;
        assert_eq!(seen.mode, KeepAwake::UntilStopped);
        if cfg!(target_os = "macos") {
            while machine.kept_awake() == 0 {
                sleep(Duration::from_millis(10)).await;
            }
        }
        drop((one, two));
        sleep(PAST).await;
        assert!(control.entry(&first).await.open);
        assert!(control.entry(&second).await.open);
        assert!(machine.kept_awake() <= 1, "one owner holds the machine");

        let mut again = machine.workspace(&first, 2).await.unwrap();
        keep_awake(&mut again, KeepAwake::Off).await;
        drop(again);
        closed(&mut control, &first).await;
        closed(&mut control, &second).await;
        machine.stop().await;
    });
}

#[cfg(target_os = "macos")]
#[test]
fn a_client_in_use_keeps_the_machine_awake() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        let mut peer = machine.workspace(&id, 2).await.unwrap();
        let report = |report, attention| PresenceReport {
            report,
            viewed: Default::default(),
            focused: None,
            attention,
            active: true,
        };
        peer.call::<presence::Update>(&report(1, Attention::Away))
            .await;
        location(&mut peer).await;
        assert_eq!(machine.kept_awake(), 0);
        peer.call::<presence::Update>(&report(2, Attention::Active))
            .await;
        while machine.kept_awake() == 0 {
            sleep(Duration::from_millis(10)).await;
        }
        machine.stop().await;
    });
}

#[test]
fn a_running_command_does_not_keep_a_workspace_and_ends_with_it() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.grace = SHORT;
        terminals::start_trusting(&mut machine);
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        let mut peer = machine.workspace(&id, 2).await.unwrap();
        terminals::start_command(&mut peer, &folder, "server").await;
        control
            .watch(&id, |entry| {
                entry.work.iter().any(|work| work.label == "sleep")
            })
            .await;
        drop(peer);
        closed(&mut control, &id).await;
        machine.stop().await;
    });
}
