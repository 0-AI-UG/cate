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
                if !self.screen.open
                    && let Some(client) = client
                {
                    client.cancel_power_observation();
                }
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
            if std::mem::take(&mut self.screen.updating) && self.screen.open {
                self.screen.error = Some("The connection closed before confirming the change.");
            }
            self.retry = None;
            return;
        };
        let reply = client.take_power_reply();
        if !self.screen.open {
            if reply.is_some() {
                self.screen.updating = false;
            }
            return;
        }
        if let Some(reply) = reply {
            let updating = std::mem::take(&mut self.screen.updating);
            let epoch = client
                .session()
                .core()
                .projection()
                .map(|p| &p.confirmed().epoch);
            match reply {
                Ok(snapshot) if epoch == Some(&snapshot.epoch) => {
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
        if self.retry.is_none_or(|retry| retry <= Instant::now()) {
            self.retry = None;
            if !self.screen.updating {
                client.observe_power(self.screen.snapshot.as_deref().map(PowerSnapshot::cursor));
            }
        }
    }
}

impl PowerScreen {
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
    use cate_model::EpochId;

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
