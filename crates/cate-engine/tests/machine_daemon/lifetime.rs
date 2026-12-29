//! How long a workspace of the machine stays open, and keeping the machine
//! awake (Electron `keepRunning.ts`, `lifetime.ts`, `power.ts`).
use super::*;
#[cfg(target_os = "macos")]
use cate_protocol::presence_rpc::{self as presence, Attention, PresenceReport};
use cate_protocol::runtime_rpc::{self as runtime, KeepAwake, PowerChange};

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
fn a_server_closes_a_workspace_nobody_is_in_unless_a_program_runs_in_it() {
    run(async {
        let mut machine = Machine::new();
        let idle = machine.folder("idle");
        let busy = machine.folder("busy");
        machine.server = true;
        machine.grace = SHORT;
        terminals::start_trusting(&mut machine);
        let mut control = machine.control().await;
        let first = control.add(&idle).await;
        let second = control.add(&busy).await;
        let mut peer = machine.workspace(&first, 1).await.unwrap();
        location(&mut peer).await;
        assert!(when_left(&mut control, Some(&first)).await.stops);
        peer.call::<runtime::Leave>(&()).await;
        drop(peer);
        closed(&mut control, &first).await;

        let mut peer = machine.workspace(&second, 1).await.unwrap();
        terminals::start_command(&mut peer, &busy, "server").await;
        // Its name may still be the shell's, which starts it.
        control.watch(&second, |entry| !entry.work.is_empty()).await;
        assert!(!when_left(&mut control, Some(&second)).await.stops);
        peer.call::<runtime::Leave>(&()).await;
        drop(peer);
        sleep(PAST).await;
        assert!(control.entry(&second).await.open);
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

async fn when_left(control: &mut Peer, id: Option<&str>) -> runtime::LeaveOutcome {
    control
        .call::<rpc::WhenLeft>(&rpc::LeaveQuery {
            id: id.map(str::to_owned),
        })
        .await
}

#[test]
fn leaving_tells_what_would_stop_who_else_is_there_and_what_runs() {
    run(async {
        let mut machine = Machine::new();
        let one = machine.folder("one");
        let two = machine.folder("two");
        terminals::start_trusting(&mut machine);
        let mut control = machine.control().await;
        let first = control.add(&one).await;
        let second = control.add(&two).await;
        assert_eq!(
            control
                .error::<rpc::WhenLeft>(&rpc::LeaveQuery {
                    id: Some("0".repeat(32))
                })
                .await,
            RpcErrorCode::Gone
        );
        // This device is in the first only; another one is in the second.
        let mut here = machine.workspace(&first, 1).await.unwrap();
        terminals::start_command(&mut here, &one, "server").await;
        let mut there = machine.workspace(&second, 2).await.unwrap();
        location(&mut there).await;
        control
            .watch(&first, |entry| {
                entry.work.iter().any(|work| work.label == "sleep")
            })
            .await;

        let leaving = when_left(&mut control, None).await;
        assert!(leaving.stops);
        assert!(leaving.other_devices.is_empty());
        assert_eq!(leaving.work[0].label, "sleep");

        let other = when_left(&mut control, Some(&second)).await;
        assert!(!other.stops);
        assert_eq!(other.other_devices, ["device-2"]);
        assert!(other.work.is_empty());

        // A keep-awake request holds what would stop.
        keep_awake(&mut control, KeepAwake::UntilStopped).await;
        assert!(!when_left(&mut control, Some(&first)).await.stops);
        keep_awake(&mut control, KeepAwake::Off).await;
        assert!(when_left(&mut control, Some(&first)).await.stops);
        machine.stop().await;
    });
}

async fn outcome(control: &mut Peer, confirmed: bool) -> runtime::UpdateOutcome {
    let status = control.call::<runtime::StopReadiness>(&()).await;
    if confirmed {
        control.call::<runtime::CommitConfirmedStop>(&status).await
    } else {
        control.call::<runtime::CommitIdleStop>(&status).await
    }
}

async fn update(control: &mut Peer, idle: bool) -> runtime::UpdateOutcome {
    let status = control.call::<runtime::UpdateReadiness>(&()).await;
    let commit = runtime::UpdateCommit {
        expected_epoch: status.epoch,
    };
    if idle {
        control.call::<runtime::CommitIdleUpdate>(&commit).await
    } else {
        control
            .call::<runtime::CommitConfirmedUpdate>(&commit)
            .await
    }
}

/// An update is followed by the next daemon, so workspaces come back to it
/// instead of reading that they were stopped.
#[test]
fn an_update_ends_the_daemon_without_telling_workspaces_they_were_stopped() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        let mut workspace = machine.workspace(&id, 1).await.unwrap();
        location(&mut workspace).await;
        assert_eq!(
            update(&mut control, true).await,
            runtime::UpdateOutcome::Committed
        );
        assert!(!workspace.ended().await, "told that it stopped");
        assert!(!control.ended().await, "told that it stopped");
        let (_stop, serving) = machine.daemon.take().unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn an_update_waits_for_other_clients_and_work_and_a_stop_ends_the_machine() {
    run(async {
        use runtime::{Readiness, UpdateOutcome};
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        terminals::start_trusting(&mut machine);
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        let status = control.call::<runtime::StopReadiness>(&()).await;
        assert_eq!(status.readiness, Readiness::Idle);

        // Another device in a workspace: nothing updates under it.
        let mut other = machine.workspace(&id, 2).await.unwrap();
        location(&mut other).await;
        assert_eq!(update(&mut control, true).await, UpdateOutcome::Shared);
        assert_eq!(update(&mut control, false).await, UpdateOutcome::Shared);
        assert_eq!(outcome(&mut control, false).await, UpdateOutcome::Shared);
        // A workspace connection stops nothing, and no caller of it does.
        let status = control.call::<runtime::StopReadiness>(&()).await;
        assert_eq!(
            other.error::<runtime::CommitConfirmedStop>(&status).await,
            RpcErrorCode::Unauthorized
        );

        terminals::start_command(&mut other, &folder, "server").await;
        control
            .watch(&id, |entry| {
                entry.work.iter().any(|work| work.label == "sleep")
            })
            .await;
        other.call::<runtime::Leave>(&()).await;
        drop(other);
        control.watch(&id, |entry| entry.devices.is_empty()).await;
        assert_eq!(update(&mut control, true).await, UpdateOutcome::Busy);

        // A confirmed stop ends the workspaces and the daemon, and says so.
        let status = control.call::<runtime::StopReadiness>(&()).await;
        assert!(status.busy);
        assert_eq!(
            control.call::<runtime::CommitConfirmedStop>(&status).await,
            UpdateOutcome::Committed
        );
        assert!(control.ended().await, "told that it stopped");
        let (_stop, serving) = machine.daemon.take().unwrap();
        serving.await.unwrap().unwrap();
    });
}

/// A newer version may only update or repair, and it judges every workspace.
#[test]
fn a_newer_version_repairs_only_once_no_workspace_works_or_the_person_says_so() {
    run(async {
        use runtime::{Readiness, UpdateOutcome};
        let mut machine = Machine::new();
        let (first, second) = (machine.folder("app"), machine.folder("site"));
        terminals::start_trusting(&mut machine);
        let mut control = machine.control().await;
        let idle = control.add(&first).await;
        let busy = control.add(&second).await;
        let mut resting = machine.workspace(&idle, 1).await.unwrap();
        location(&mut resting).await;
        let mut working = machine.workspace(&busy, 1).await.unwrap();
        terminals::start_command(&mut working, &second, "server").await;
        control
            .watch(&busy, |entry| {
                entry.work.iter().any(|work| work.label == "sleep")
            })
            .await;
        for mut peer in [resting, working] {
            peer.call::<runtime::Leave>(&()).await;
        }
        control.watch(&idle, |entry| entry.devices.is_empty()).await;
        control.watch(&busy, |entry| entry.devices.is_empty()).await;
        control.call::<runtime::Leave>(&()).await;
        drop(control);

        // Naming a workspace, the newer client still reaches only the machine.
        let mut newer = Peer::new(
            NegotiatedConnection::connect_workspace(
                connect_local(&machine.socket()).await.unwrap(),
                VersionInfo {
                    compatibility: cate_protocol::COMPATIBILITY_VERSION + 1,
                    ..VersionInfo::default()
                },
                device(1),
                busy.clone(),
                deadline(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(
            newer.error::<rpc::List>(&()).await,
            RpcErrorCode::Incompatible
        );
        let status = newer.call::<runtime::RepairReadiness>(&()).await;
        assert_eq!(status.readiness, Readiness::Busy);
        let commit = runtime::UpdateCommit {
            expected_epoch: status.epoch,
        };
        assert_eq!(
            newer.call::<runtime::CommitIdleRepair>(&commit).await,
            UpdateOutcome::Busy
        );
        assert_eq!(
            newer.call::<runtime::CommitConfirmedRepair>(&commit).await,
            UpdateOutcome::Committed
        );
        drop(newer);
        let (_stop, serving) = machine.daemon.take().unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn a_daemon_nothing_holds_stops_by_itself() {
    run(async {
        let mut machine = Machine::new();
        let folder = machine.folder("app");
        machine.grace = SHORT;
        machine.start();
        let mut control = machine.control().await;
        let id = control.add(&folder).await;
        sleep(PAST).await;
        assert!(!control.entry(&id).await.open, "a client keeps it");
        drop(control);
        let (_stop, serving) = machine.daemon.take().unwrap();
        serving.await.unwrap().unwrap();

        // Nobody came at all: it goes too. A keep-awake request holds it.
        machine.start();
        let mut control = machine.control().await;
        keep_awake(&mut control, KeepAwake::UntilStopped).await;
        control.call::<runtime::Leave>(&()).await;
        drop(control);
        sleep(PAST).await;
        let mut control = machine.control().await;
        keep_awake(&mut control, KeepAwake::Off).await;
        control.call::<runtime::Leave>(&()).await;
        drop(control);
        let (_stop, serving) = machine.daemon.take().unwrap();
        serving.await.unwrap().unwrap();
    });
}
