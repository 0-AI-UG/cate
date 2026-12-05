use super::{WorkspacesView, bind_button_action, worker::Request};
use cate_client::ReconnectState;
use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    RpcErrorCode,
    runtime_rpc::{KeepAwake, LifetimeActivityChange, LifetimeChange, PowerChange, PowerSnapshot},
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, Role,
    base::Disableable,
    component::{ActiveTheme, button::Button},
    div,
    prelude::*,
};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

mod lifetime;
use lifetime::LifetimeScreen;

const RETRY_DELAY: Duration = Duration::from_secs(1);
const READ_ERROR: &str = "Could not read workspace power status. Retrying…";

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct PowerScreen {
    pub open: bool,
    snapshot: Option<Arc<PowerSnapshot>>,
    updating: bool,
    error: Option<&'static str>,
    lifetime: LifetimeScreen,
}

pub(super) enum PowerIntent {
    Toggle,
    /// Legacy `toggleKeepAwake` (Option-Command-K): reads the current
    /// status, then turns a manual request off or keeps the machine awake
    /// until the runtime stops, whether or not the popover is open.
    ToggleKeepAwake,
    /// The keep-awake flyout (legacy `KeepAwakeButton` durations): reads
    /// the current status, then requests `mode`, with or without the
    /// popover open.
    SetKeepAwake(KeepAwake),
    Change(PowerChange),
    Lifetime(LifetimeIntent),
}

#[derive(Clone)]
pub(super) enum LifetimeIntent {
    Availability(LifetimeChange),
    Activity(LifetimeActivityChange),
}

#[derive(Default)]
pub(super) struct WorkspacePower {
    screen: PowerScreen,
    retry: Option<Instant>,
    toggle: KeepAwakeToggle,
    /// The mode the flyout requested; `None` toggles (the shortcut).
    target: Option<KeepAwake>,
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
    pub(super) fn screen(&self) -> &PowerScreen {
        &self.screen
    }

    pub(super) fn retry_deadline(&self) -> Option<Instant> {
        self.retry
            .into_iter()
            .chain(self.screen.lifetime.retry_deadline())
            .min()
    }

    pub(super) fn act(
        &mut self,
        mut client: Option<&mut LocalReconnectSession>,
        intent: PowerIntent,
    ) {
        match intent {
            PowerIntent::Toggle => {
                self.screen.open = !self.screen.open;
                self.screen.snapshot = None;
                self.screen.error = None;
                self.retry = None;
                self.screen
                    .lifetime
                    .reset_observation(client.as_deref_mut());
                // Both sides read afresh: the closed side keeps observing
                // for the keep-awake indicator.
                if let Some(client) = client {
                    client.cancel_power_observation();
                }
            }
            PowerIntent::ToggleKeepAwake | PowerIntent::SetKeepAwake(_) => {
                if self.toggle == KeepAwakeToggle::Idle {
                    self.toggle = KeepAwakeToggle::Requested;
                    self.target = match intent {
                        PowerIntent::SetKeepAwake(mode) => Some(mode),
                        _ => None,
                    };
                }
                self.reconcile(client);
            }
            PowerIntent::Change(change) => {
                if self.screen.accepts(&change)
                    && let Some(client) = client
                    && client.change_power(&change)
                {
                    self.screen.updating = true;
                    self.screen.error = None;
                    self.retry = None;
                }
            }
            PowerIntent::Lifetime(intent) => {
                if self.screen.open
                    && let Some(client) = client
                {
                    self.screen.lifetime.change(client, intent);
                }
            }
        }
    }

    pub(super) fn reconcile(&mut self, mut client: Option<&mut LocalReconnectSession>) {
        self.screen
            .lifetime
            .reconcile(client.as_deref_mut(), self.screen.open);
        let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        else {
            self.screen.snapshot = None;
            self.toggle = KeepAwakeToggle::Idle;
            if std::mem::take(&mut self.screen.updating) && self.screen.open {
                self.screen.error = Some("The connection closed before confirming the change.");
            }
            self.retry = None;
            return;
        };
        let reply = client.take_power_reply();
        if !self.screen.open {
            // Closed, the status stays observed for the keep-awake indicator.
            if let Some(reply) = reply {
                self.screen.updating = false;
                self.toggle = match self.toggle {
                    KeepAwakeToggle::Reading => KeepAwakeToggle::Requested,
                    KeepAwakeToggle::Changing => KeepAwakeToggle::Idle,
                    toggle => toggle,
                };
                match reply {
                    Ok(snapshot) if confirmed_epoch(client) == Some(&snapshot.epoch) => {
                        self.screen.snapshot = Some(Arc::new(snapshot));
                    }
                    _ => {
                        self.screen.snapshot = None;
                        self.retry = Some(Instant::now() + RETRY_DELAY);
                    }
                }
            }
            if self.toggle == KeepAwakeToggle::Requested {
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
            return;
        }
        if let Some(reply) = reply {
            let updating = std::mem::take(&mut self.screen.updating);
            // Opening the popover adopts a closed-popover read; a change
            // answered here needs nothing more.
            self.toggle = match self.toggle {
                KeepAwakeToggle::Reading => KeepAwakeToggle::Requested,
                KeepAwakeToggle::Changing => KeepAwakeToggle::Idle,
                toggle => toggle,
            };
            match reply {
                Ok(snapshot) if confirmed_epoch(client) == Some(&snapshot.epoch) => {
                    self.screen.snapshot = Some(Arc::new(snapshot));
                    if updating || self.screen.error == Some(READ_ERROR) {
                        self.screen.error = None;
                    }
                }
                Err(error) if updating => {
                    self.screen.snapshot = None;
                    self.screen.error = Some(if error.code == RpcErrorCode::Conflict {
                        "Power settings changed. Review the current status and try again."
                    } else {
                        "The runtime did not confirm the keep-awake change."
                    });
                }
                _ => {
                    self.screen.snapshot = None;
                    self.screen.error = Some(READ_ERROR);
                    self.retry = Some(Instant::now() + RETRY_DELAY);
                }
            }
        }
        if self.toggle == KeepAwakeToggle::Requested
            && !self.screen.updating
            && let Some(change) = self
                .screen
                .snapshot
                .as_deref()
                .and_then(|snapshot| requested(snapshot, self.target))
        {
            self.toggle = KeepAwakeToggle::Idle;
            if self.screen.accepts(&change) && client.change_power(&change) {
                self.screen.updating = true;
                self.screen.error = None;
                self.retry = None;
            }
        }
        if self.retry.is_none_or(|retry| retry <= Instant::now()) {
            self.retry = None;
            if !self.screen.updating {
                client.observe_power(self.screen.snapshot.as_deref().map(PowerSnapshot::cursor));
            }
        }
    }
}

fn confirmed_epoch(client: &LocalReconnectSession) -> Option<&cate_model::EpochId> {
    client
        .session()
        .core()
        .projection()
        .map(|p| &p.confirmed().epoch)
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
    /// The manual keep-awake request and its scheduled end (runtime Unix
    /// milliseconds), once a supported status is known.
    pub(super) fn keep_awake(&self) -> Option<(KeepAwake, Option<u64>)> {
        self.snapshot
            .as_deref()
            .filter(|snapshot| snapshot.supported)
            .map(|snapshot| (snapshot.mode, snapshot.expires_at_ms))
    }

    fn accepts(&self, change: &PowerChange) -> bool {
        self.open
            && !self.updating
            && self.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.supported
                    && snapshot.epoch == change.epoch
                    && snapshot.revision == change.expected_revision
                    && (snapshot.mode != change.mode
                        || matches!(change.mode, KeepAwake::Timed { .. }))
            })
    }
}

pub(super) fn render(
    screen: &PowerScreen,
    folder: &cate_desktop::DesktopWorkspace,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let status = match screen.snapshot.as_ref() {
        _ if screen.updating => "Changing keep-awake setting…".into(),
        None => "Waiting for workspace power status…".into(),
        Some(snapshot) if !snapshot.supported => {
            "Keep-awake is unavailable on this machine.".into()
        }
        Some(snapshot) => manual_status(snapshot.mode),
    };
    let automatic = screen.snapshot.as_ref().and_then(|snapshot| {
        snapshot.supported.then_some(if snapshot.automatic {
            "Automatic keep-awake is active."
        } else {
            "Automatic keep-awake is idle."
        })
    });
    let theme = cx.theme();
    let mut panel = div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_1()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .text_sm()
        .child(
            div()
                .id("workspace-manual-power-status")
                .role(Role::Label)
                .aria_value(status.clone())
                .child(status),
        )
        .when_some(automatic, |panel, automatic| {
            panel.child(
                div()
                    .id("workspace-automatic-power-status")
                    .role(Role::Label)
                    .aria_value(automatic)
                    .child(automatic),
            )
        })
        .when_some(screen.error, |panel, error| {
            panel.child(div().text_color(theme.danger).child(error))
        });
    if let Some(snapshot) = screen
        .snapshot
        .as_ref()
        .filter(|snapshot| snapshot.supported)
    {
        let buttons = [
            (
                "power-30-min",
                "30 Minutes",
                KeepAwake::Timed { seconds: 1_800 },
            ),
            (
                "power-one-hour",
                "1 Hour",
                KeepAwake::Timed { seconds: 3_600 },
            ),
            (
                "power-until-stopped",
                "Until Runtime Stops",
                KeepAwake::UntilStopped,
            ),
            ("power-off", "Turn Off", KeepAwake::Off),
        ]
        .into_iter()
        .map(|(id, label, mode)| {
            let folder = folder.to_owned();
            let change = PowerChange {
                epoch: snapshot.epoch.clone(),
                expected_revision: snapshot.revision,
                mode,
            };
            bind_button_action(
                Button::new(id)
                    .label(label)
                    .disabled(!screen.accepts(&change)),
                cx,
                move |view, _, cx| {
                    view.request(
                        Request::Power {
                            folder: folder.clone(),
                            intent: PowerIntent::Change(change.clone()),
                        },
                        cx,
                    );
                },
            )
        });
        panel = panel.child(div().flex().flex_wrap().gap_2().children(buttons));
    }
    panel
        .child(lifetime::render(&screen.lifetime, folder, cx))
        .into_any_element()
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
pub(super) fn keep_awake_label(state: Option<(KeepAwake, Option<u64>)>, now_ms: u64) -> String {
    match state {
        None | Some((KeepAwake::Off, _)) => "Keep awake: off".into(),
        Some((KeepAwake::UntilStopped, _)) => "Keep awake: unlimited".into(),
        Some((KeepAwake::Timed { .. }, end)) => {
            format!("Keep awake: {} remaining", remaining_label(end, now_ms))
        }
    }
}

fn manual_status(mode: KeepAwake) -> String {
    match mode {
        KeepAwake::Off => "Manual keep-awake is off.".into(),
        KeepAwake::UntilStopped => "Keeping the machine awake until the runtime stops.".into(),
        KeepAwake::Timed { seconds } if seconds.is_multiple_of(60) => {
            format!(
                "Timed keep-awake is active ({0} min request).",
                seconds / 60
            )
        }
        KeepAwake::Timed { seconds } => {
            format!("Timed keep-awake is active ({seconds} sec request).")
        }
    }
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
        assert_eq!(keep_awake_label(None, now), "Keep awake: off");
        assert_eq!(
            keep_awake_label(Some((KeepAwake::Off, None)), now),
            "Keep awake: off"
        );
        assert_eq!(
            keep_awake_label(Some((KeepAwake::UntilStopped, None)), now),
            "Keep awake: unlimited"
        );
        assert_eq!(
            keep_awake_label(
                Some((KeepAwake::Timed { seconds: 3_600 }, Some(now + 59 * 60_000))),
                now
            ),
            "Keep awake: 59m remaining"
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

    #[tokio::test]
    async fn the_keep_awake_shortcut_updates_the_runtime_with_power_controls_closed_or_open() {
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
            assert!(!power.screen().open);
            let enabled = observer.runtime_power_status().await.unwrap();
            assert_eq!(enabled.mode, KeepAwake::UntilStopped);
            // The closed screen keeps the status for the indicator.
            assert_eq!(
                power.screen().keep_awake(),
                Some((KeepAwake::UntilStopped, None))
            );
            assert_eq!(enabled.revision, initial.revision + 1);
            assert_eq!(enabled.epoch, initial.epoch);

            power.act(Some(&mut shortcut), PowerIntent::Toggle);
            power.reconcile(Some(&mut shortcut));
            while power.screen().snapshot.is_none() {
                shortcut.step().await.unwrap();
                power.reconcile(Some(&mut shortcut));
            }
            assert_eq!(power.screen().snapshot.as_deref(), Some(&enabled));
            power.act(Some(&mut shortcut), PowerIntent::ToggleKeepAwake);
            while power.screen().updating {
                shortcut.step().await.unwrap();
                power.reconcile(Some(&mut shortcut));
            }
            let disabled = observer.runtime_power_status().await.unwrap();
            assert_eq!(disabled.mode, KeepAwake::Off);
            assert_eq!(disabled.revision, enabled.revision + 1);
            assert_eq!(disabled.epoch, initial.epoch);
            assert!(power.screen().open);
            assert_eq!(power.screen().snapshot.as_deref(), Some(&disabled));

            shortcut.stop();
            observer.stop();
            let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
            kill_process(pid, Signal::TERM).unwrap();
            assert!(runtime.wait().await.unwrap().success());
        })
        .await
        .expect("the private keep-awake round trip must finish");
    }

    #[test]
    fn actions_require_a_visible_current_supported_snapshot() {
        let epoch = EpochId::new("workspace-power-test").unwrap();
        let snapshot = PowerSnapshot {
            epoch: epoch.clone(),
            revision: 6,
            supported: true,
            mode: KeepAwake::Off,
            expires_at_ms: None,
            automatic: true,
        };
        let mut screen = PowerScreen {
            open: true,
            snapshot: Some(Arc::new(snapshot)),
            ..PowerScreen::default()
        };
        let mut change = PowerChange {
            epoch,
            expected_revision: 5,
            mode: KeepAwake::UntilStopped,
        };
        assert!(!screen.accepts(&change));
        change.expected_revision = 6;
        assert!(screen.accepts(&change));
        screen.updating = true;
        assert!(!screen.accepts(&change));
        screen.updating = false;
        change.epoch = EpochId::new("previous-power-test").unwrap();
        assert!(!screen.accepts(&change));
        screen.open = false;
        change.epoch = screen.snapshot.as_ref().unwrap().epoch.clone();
        assert!(!screen.accepts(&change));
    }
}
