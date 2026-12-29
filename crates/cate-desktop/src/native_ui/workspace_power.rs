use cate_client::ReconnectState;
use cate_desktop::LocalReconnectSession;
use cate_protocol::runtime_rpc::{KeepAwake, LidState, PowerChange, PowerSnapshot, RuntimeMachine};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

const RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct PowerScreen {
    snapshot: Option<Arc<PowerSnapshot>>,
    /// What the computer said to the workspace shown before, until this one
    /// is answered. It is the computer's state, not the workspace's.
    before: Option<Arc<PowerSnapshot>>,
    updating: bool,
    /// A keep-awake request is under way.
    requesting: bool,
    /// The last keep-awake request did not go through.
    request_failed: bool,
    /// The computer it runs on, once it answered.
    machine: Option<RuntimeMachine>,
}

/// The canvas button's view of the manual keep-awake request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KeepAwakeStatus {
    /// The request and its scheduled end (runtime Unix milliseconds), once a
    /// supported status is known.
    pub state: Option<(KeepAwake, Option<u64>)>,
    pub requesting: bool,
    pub failed: bool,
    /// Whether a request keeps the screen on, where the computer can.
    pub screen: Option<bool>,
    /// None without a lid.
    pub lid: Option<LidState>,
    /// Why the last change of the lid did not happen.
    pub refusal: Option<String>,
}

/// A change of one of the switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Switch {
    Screen(bool),
    Lid(bool),
}

impl Default for KeepAwakeStatus {
    fn default() -> Self {
        PowerScreen::default().keep_awake()
    }
}

impl KeepAwakeStatus {
    /// No change can be asked for now.
    pub fn pending(&self) -> bool {
        self.state.is_none() || self.requesting
    }
}

pub(super) enum PowerIntent {
    /// Legacy `toggleKeepAwake` (Option-Command-K): reads the current
    /// status, then turns a manual request off or keeps the machine awake
    /// until the runtime stops,
    ToggleKeepAwake,
    /// The keep-awake flyout (legacy `KeepAwakeButton` durations): reads
    /// the current status, then requests `mode`, with or without the
    /// popover open.
    SetKeepAwake(KeepAwake),
    /// The flyout's "Keep screen on" and "Run with lid closed".
    Switch(Switch),
}

#[derive(Default)]
pub(super) struct WorkspacePower {
    screen: PowerScreen,
    retry: Option<Instant>,
    toggle: KeepAwakeToggle,
    /// The mode the flyout requested; `None` toggles (the shortcut).
    target: Option<KeepAwake>,
    /// A switch flipped and not yet sent.
    switch: Option<Switch>,
    /// The change in flight is a switch's, which holds up nothing else
    /// (Electron only waits for a duration).
    switching: bool,
}

/// Progress of a keep-awake toggle requested by the shortcut.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum KeepAwakeToggle {
    #[default]
    Idle,
    /// Waiting to read the current status.
    Requested,
    /// The status read is in flight (popover closed).
    Reading,
    /// The change is in flight (popover closed).
    Changing,
}

impl WorkspacePower {
    /// Starts from what the computer last said.
    pub(super) fn knowing(before: Option<Arc<PowerSnapshot>>) -> Self {
        Self {
            screen: PowerScreen {
                before,
                ..PowerScreen::default()
            },
            ..Self::default()
        }
    }

    pub(super) fn screen(&self) -> &PowerScreen {
        &self.screen
    }

    pub(super) fn retry_deadline(&self) -> Option<Instant> {
        self.retry
    }

    pub(super) fn act(&mut self, client: Option<&mut LocalReconnectSession>, intent: PowerIntent) {
        match intent {
            PowerIntent::ToggleKeepAwake | PowerIntent::SetKeepAwake(_) => {
                if self.toggle == KeepAwakeToggle::Idle || self.switching {
                    self.switching = false;
                    self.screen.request_failed = false;
                    self.toggle = KeepAwakeToggle::Requested;
                    self.target = match intent {
                        PowerIntent::SetKeepAwake(mode) => Some(mode),
                        _ => None,
                    };
                }
                self.reconcile(client);
            }
            PowerIntent::Switch(switch) => {
                self.screen.request_failed = false;
                self.switch = Some(switch);
                self.reconcile(client);
            }
        }
    }

    pub(super) fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>) {
        self.step(client);
        self.switching &= self.toggle != KeepAwakeToggle::Idle;
        let changing = self.toggle != KeepAwakeToggle::Idle && !self.switching;
        self.screen.requesting = changing || self.screen.updating;
    }

    pub(super) fn set_machine(&mut self, machine: Option<&RuntimeMachine>) {
        if self.screen.machine.as_ref() != machine {
            self.screen.machine = machine.cloned();
        }
    }

    fn step(&mut self, client: Option<&mut LocalReconnectSession>) {
        let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        else {
            // A connection that is lost says nothing any more; one still
            // being made leaves what the computer last said.
            if self.screen.snapshot.take().is_some() {
                self.screen.before = None;
            }
            self.screen.request_failed |=
                self.toggle != KeepAwakeToggle::Idle || self.screen.updating;
            self.screen.updating = false;
            self.toggle = KeepAwakeToggle::Idle;
            self.switch = None;
            self.retry = None;
            return;
        };
        let reply = client.take_power_reply();
        // The status stays observed for the keep-awake indicator.
        if let Some(reply) = reply {
            let changing = std::mem::take(&mut self.screen.updating)
                || self.toggle == KeepAwakeToggle::Changing;
            self.toggle = match self.toggle {
                KeepAwakeToggle::Reading => KeepAwakeToggle::Requested,
                KeepAwakeToggle::Changing => KeepAwakeToggle::Idle,
                toggle => toggle,
            };
            match reply {
                Ok(snapshot) => {
                    self.screen.snapshot = Some(Arc::new(snapshot));
                    self.screen.before = None;
                }
                _ => {
                    self.screen.request_failed |= changing;
                    self.screen.snapshot = None;
                    self.screen.before = None;
                    self.retry = Some(Instant::now() + RETRY_DELAY);
                }
            }
        }
        if self.toggle == KeepAwakeToggle::Idle
            && let Some(switch) = self.switch
            && send(client, switch)
        {
            self.switch = None;
            self.switching = true;
            self.toggle = KeepAwakeToggle::Changing;
        } else if self.toggle == KeepAwakeToggle::Requested {
            // A known status changes at once; otherwise read it first.
            let target = self.target;
            match self
                .screen
                .snapshot
                .as_deref()
                .map(|snapshot| requested(snapshot, target))
            {
                Some(Some(change)) if client.change_power(&change) => {
                    self.toggle = KeepAwakeToggle::Changing;
                }
                Some(None) => self.toggle = KeepAwakeToggle::Idle,
                Some(Some(_)) => {}
                None if client.observe_power(None) => {
                    self.toggle = KeepAwakeToggle::Reading;
                }
                None => {}
            }
        } else if self.toggle == KeepAwakeToggle::Idle
            && self.retry.is_none_or(|retry| retry <= Instant::now())
        {
            self.retry = None;
            client.observe_power(self.screen.snapshot.as_deref().map(PowerSnapshot::cursor));
        }
    }
}

fn send(client: &mut LocalReconnectSession, switch: Switch) -> bool {
    match switch {
        Switch::Screen(on) => client.keep_screen_on(on),
        Switch::Lid(on) => client.run_with_lid_closed(on),
    }
}

/// The change a keep-awake request makes: to `target`, or toggled. A
/// request for the mode already running changes nothing, except a timed one,
/// which restarts its timer.
fn requested(snapshot: &PowerSnapshot, target: Option<KeepAwake>) -> Option<PowerChange> {
    match target {
        None => toggled(snapshot),
        Some(mode)
            if snapshot.supported
                && (snapshot.mode != mode || matches!(mode, KeepAwake::Timed { .. })) =>
        {
            Some(PowerChange {
                epoch: snapshot.epoch.clone(),
                expected_revision: snapshot.revision,
                mode,
            })
        }
        Some(_) => None,
    }
}

/// Legacy `toggleKeepAwake`: any manual request turns off, otherwise the
/// machine stays awake until the runtime stops.
fn toggled(snapshot: &PowerSnapshot) -> Option<PowerChange> {
    snapshot.supported.then(|| PowerChange {
        epoch: snapshot.epoch.clone(),
        expected_revision: snapshot.revision,
        mode: if snapshot.mode == KeepAwake::Off {
            KeepAwake::UntilStopped
        } else {
            KeepAwake::Off
        },
    })
}

impl PowerScreen {
    #[cfg(test)]
    pub(super) fn computer(&self) -> Option<&str> {
        self.machine.as_ref()?.name()
    }

    /// The computer's keep awake as far as it is known here.
    pub(super) fn known(&self) -> Option<&Arc<PowerSnapshot>> {
        self.snapshot.as_ref().or(self.before.as_ref())
    }

    pub(super) fn keep_awake(&self) -> KeepAwakeStatus {
        let snapshot = self.known().map(Arc::as_ref);
        KeepAwakeStatus {
            screen: snapshot
                .filter(|snapshot| snapshot.can_keep_screen_on)
                .map(|snapshot| snapshot.keep_screen_on),
            lid: snapshot.and_then(|snapshot| snapshot.lid),
            refusal: snapshot.and_then(|snapshot| snapshot.lid_refusal.clone()),
            state: snapshot
                .filter(|snapshot| snapshot.supported)
                .map(|snapshot| (snapshot.mode, snapshot.expires_at_ms)),
            requesting: self.requesting,
            failed: self.request_failed,
        }
    }
}

/// The keep-awake button's time left (legacy `remainingLabel`): `∞` until
/// the runtime stops, else whole minutes rounded up, as `2h 5m` past an hour.
pub(super) fn remaining_label(expires_at_ms: Option<u64>, now_ms: u64) -> String {
    let Some(end) = expires_at_ms else {
        return "∞".into();
    };
    let minutes = end.saturating_sub(now_ms).div_ceil(60_000).max(1);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// The keep-awake button's accessible name (legacy `KeepAwakeButton`).
/// What the Keep Awake button is called. The screen and the lid of another
/// computer are nobody's here, so `status` holds them only for this one.
pub(super) fn keep_awake_label(status: &KeepAwakeStatus, now_ms: u64) -> String {
    if status.failed {
        return "Keep awake failed, retry".into();
    }
    let mut label = match status.state {
        None | Some((KeepAwake::Off, _)) => {
            return if status.lid == Some(LidState::Left) {
                "Keep awake: off, but closing the lid does not sleep this computer".into()
            } else {
                "Keep awake: off".into()
            };
        }
        Some((KeepAwake::UntilStopped, _)) => "Keep awake: unlimited".to_owned(),
        Some((KeepAwake::Timed { .. }, end)) => {
            format!("Keep awake: {} remaining", remaining_label(end, now_ms))
        }
    };
    if status.screen == Some(true) {
        label.push_str(", screen on");
    }
    if status.lid == Some(LidState::On) {
        label.push_str(", runs with lid closed");
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_desktop::LocalDocumentSession;
    use cate_foundation::paths::{DataPaths, WorkspacePaths};
    use cate_model::{ClientId, EpochId};
    use cate_protocol::ClientDeclaration;
    use cate_test_support::{FixtureProcess, TestRun};
    use rustix::process::{Pid, Signal, kill_process};
    use std::{fs, path::Path, process::Command};

    #[test]
    fn the_keep_awake_button_names_its_state_and_time_left() {
        let now = 1_000_000;
        assert_eq!(remaining_label(None, now), "∞");
        assert_eq!(remaining_label(Some(now + 1), now), "1m");
        assert_eq!(remaining_label(Some(now - 5), now), "1m");
        assert_eq!(remaining_label(Some(now + 30 * 60_000), now), "30m");
        assert_eq!(remaining_label(Some(now + 60 * 60_000), now), "1h");
        assert_eq!(remaining_label(Some(now + 125 * 60_000 - 1), now), "2h 5m");
        let hour = KeepAwake::Timed { seconds: 3_600 };
        for (state, label) in [
            (None, "Keep awake: off"),
            (Some((KeepAwake::Off, None)), "Keep awake: off"),
            (
                Some((KeepAwake::UntilStopped, None)),
                "Keep awake: unlimited",
            ),
            (
                Some((hour, Some(now + 59 * 60_000))),
                "Keep awake: 59m remaining",
            ),
        ] {
            let status = KeepAwakeStatus {
                state,
                requesting: false,
                failed: false,
                screen: None,
                lid: None,
                refusal: None,
            };
            assert_eq!(keep_awake_label(&status, now), label);
            assert_eq!(status.pending(), state.is_none());
            let failed = KeepAwakeStatus {
                failed: true,
                ..status
            };
            assert_eq!(keep_awake_label(&failed, now), "Keep awake failed, retry");
        }
    }

    #[test]
    fn the_label_tells_of_the_screen_and_the_lid() {
        let status = |mode, lid| KeepAwakeStatus {
            state: Some((mode, None)),
            requesting: false,
            failed: false,
            screen: Some(true),
            lid: Some(lid),
            refusal: None,
        };
        assert_eq!(
            keep_awake_label(&status(KeepAwake::UntilStopped, LidState::On), 0),
            "Keep awake: unlimited, screen on, runs with lid closed"
        );
        assert_eq!(
            keep_awake_label(&status(KeepAwake::Off, LidState::Left), 0),
            "Keep awake: off, but closing the lid does not sleep this computer"
        );
    }

    #[test]
    fn the_shortcut_turns_any_manual_request_off_and_otherwise_keeps_awake() {
        let mut snapshot = PowerSnapshot {
            epoch: EpochId::new("workspace-power-toggle").unwrap(),
            revision: 3,
            supported: true,
            mode: KeepAwake::Off,
            expires_at_ms: None,
            automatic: true,
            keep_screen_on: false,
            can_keep_screen_on: true,
            lid: None,
            lid_refusal: None,
        };
        let change = toggled(&snapshot).unwrap();
        assert_eq!(
            (change.mode, change.expected_revision, &change.epoch),
            (KeepAwake::UntilStopped, 3, &snapshot.epoch)
        );
        for mode in [KeepAwake::UntilStopped, KeepAwake::Timed { seconds: 1_800 }] {
            snapshot.mode = mode;
            assert_eq!(toggled(&snapshot).unwrap().mode, KeepAwake::Off);
        }
        snapshot.supported = false;
        assert!(toggled(&snapshot).is_none());
    }

    #[test]
    fn the_flyout_requests_its_duration_and_restarts_a_running_timer() {
        let mut snapshot = PowerSnapshot {
            epoch: EpochId::new("workspace-power-flyout").unwrap(),
            revision: 4,
            supported: true,
            mode: KeepAwake::Off,
            expires_at_ms: None,
            automatic: true,
            keep_screen_on: false,
            can_keep_screen_on: true,
            lid: None,
            lid_refusal: None,
        };
        let half_hour = KeepAwake::Timed { seconds: 1_800 };
        let change = requested(&snapshot, Some(half_hour)).unwrap();
        assert_eq!((change.mode, change.expected_revision), (half_hour, 4));
        assert!(requested(&snapshot, Some(KeepAwake::Off)).is_none());
        snapshot.mode = half_hour;
        assert_eq!(
            requested(&snapshot, Some(half_hour)).unwrap().mode,
            half_hour
        );
        snapshot.mode = KeepAwake::UntilStopped;
        assert!(requested(&snapshot, Some(KeepAwake::UntilStopped)).is_none());
        assert_eq!(requested(&snapshot, None).unwrap().mode, KeepAwake::Off);
        snapshot.supported = false;
        assert!(requested(&snapshot, Some(half_hour)).is_none());
    }

    #[test]
    fn the_next_workspace_of_a_computer_shows_its_keep_awake_at_once() {
        let known = Arc::new(PowerSnapshot {
            epoch: EpochId::new("workspace-power-switch").unwrap(),
            revision: 2,
            supported: true,
            mode: KeepAwake::UntilStopped,
            expires_at_ms: None,
            automatic: false,
            keep_screen_on: false,
            can_keep_screen_on: false,
            lid: None,
            lid_refusal: None,
        });
        let mut power = WorkspacePower::knowing(Some(known));
        // Its connection is not there yet.
        power.reconcile(None);
        let status = power.screen().keep_awake();
        assert_eq!(status.state, Some((KeepAwake::UntilStopped, None)));
        assert!(!status.pending() && !status.failed);
        assert_eq!(WorkspacePower::default().screen().keep_awake().state, None);
    }

    #[tokio::test]
    async fn the_keep_awake_shortcut_updates_the_runtime() {
        tokio::time::timeout(Duration::from_secs(12), async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let workspace = fixture.root().join("project");
            let shell_home = fixture.root().join("shell");
            fs::create_dir(&workspace).unwrap();
            fs::create_dir(&shell_home).unwrap();
            let paths = WorkspacePaths::new(
                &workspace,
                &DataPaths::new(&fixture.root().join("data")).unwrap(),
            )
            .unwrap();
            let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a test engine");
            let mut runtime = FixtureProcess::spawn(
                Command::new(engine)
                    .arg("serve")
                    .arg(paths.workspace())
                    .arg("--data-root")
                    .arg(paths.data_root())
                    .args(["--shell", "/bin/sh", "--shell-home"])
                    .arg(&shell_home)
                    .current_dir(fixture.root())
                    .env_clear(),
            )
            .unwrap();
            assert_eq!(
                runtime.read_json("").await.unwrap()["runtime_id"],
                paths.runtime_id()
            );

            let connect = |name: &str, key: u8| {
                LocalReconnectSession::new(
                    LocalDocumentSession::new(ClientId::new(name).unwrap()),
                    paths.socket(),
                    ClientDeclaration {
                        kind: Default::default(),
                        public_key: vec![key],
                        name: name.into(),
                        features: vec![],
                    },
                )
            };
            let mut shortcut = connect("power-shortcut", 17);
            let mut observer = connect("power-observer", 18);
            for connection in [&mut shortcut, &mut observer] {
                while !matches!(connection.state(), ReconnectState::Live { .. }) {
                    connection.step().await.unwrap();
                }
            }

            let initial = observer.runtime_power_status().await.unwrap();
            assert!(initial.supported);
            assert_eq!(initial.mode, KeepAwake::Off);
            let mut power = WorkspacePower::default();
            power.act(Some(&mut shortcut), PowerIntent::ToggleKeepAwake);
            assert_eq!(power.toggle, KeepAwakeToggle::Reading);
            while power.toggle != KeepAwakeToggle::Idle {
                shortcut.step().await.unwrap();
                power.reconcile(Some(&mut shortcut));
            }
            let enabled = observer.runtime_power_status().await.unwrap();
            assert_eq!(enabled.mode, KeepAwake::UntilStopped);
            // The closed screen keeps the status for the indicator.
            let status = power.screen().keep_awake();
            assert_eq!(
                (status.state, status.requesting, status.failed),
                (Some((KeepAwake::UntilStopped, None)), false, false)
            );
            assert_eq!(enabled.revision, initial.revision + 1);
            assert_eq!(enabled.epoch, initial.epoch);

            power.act(Some(&mut shortcut), PowerIntent::ToggleKeepAwake);
            while power.toggle != KeepAwakeToggle::Idle || power.screen().updating {
                shortcut.step().await.unwrap();
                power.reconcile(Some(&mut shortcut));
            }
            let disabled = observer.runtime_power_status().await.unwrap();
            assert_eq!(disabled.mode, KeepAwake::Off);
            assert_eq!(disabled.revision, enabled.revision + 1);
            assert_eq!(disabled.epoch, initial.epoch);

            // A request the connection did not outlive can be tried again.
            power.reconcile(Some(&mut shortcut));
            while power.screen().keep_awake().pending() {
                shortcut.step().await.unwrap();
                power.reconcile(Some(&mut shortcut));
            }
            power.act(Some(&mut shortcut), PowerIntent::ToggleKeepAwake);
            let asked = power.screen().keep_awake();
            assert!(asked.requesting && !asked.failed);
            shortcut.stop();
            power.reconcile(Some(&mut shortcut));
            let failed = power.screen().keep_awake();
            assert!(failed.failed && !failed.requesting && failed.pending());
            shortcut.retry().unwrap();
            while !matches!(shortcut.state(), ReconnectState::Live { .. }) {
                shortcut.step().await.unwrap();
            }

            shortcut.stop();
            observer.stop();
            let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
            kill_process(pid, Signal::TERM).unwrap();
            assert!(runtime.wait().await.unwrap().success());
        })
        .await
        .expect("the private keep-awake round trip must finish");
    }
}
