use super::{
    LifetimeIntent, PowerIntent, RETRY_DELAY, Request, WorkspacesView, bind_button_action,
};
use cate_client::ReconnectState;
use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    RpcErrorCode,
    runtime_rpc::{LifetimeActivityChange, LifetimeChange, LifetimeSnapshot},
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, Role,
    base::Disableable,
    component::{ActiveTheme, button::Button},
    div,
    prelude::*,
};
use std::sync::Arc;
use tokio::time::Instant;

const READ_ERROR: &str = "Could not read workspace lifetime settings. Retrying…";

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct LifetimeScreen {
    snapshot: Option<Arc<LifetimeSnapshot>>,
    updating: bool,
    error: Option<&'static str>,
    retry: Option<Instant>,
}

impl LifetimeScreen {
    pub(super) fn retry_deadline(&self) -> Option<Instant> {
        self.retry
    }

    pub(super) fn reset_observation(&mut self, client: Option<&mut LocalReconnectSession>) {
        self.snapshot = None;
        self.error = None;
        self.retry = None;
        if let Some(client) = client {
            client.cancel_lifetime_observation();
        }
    }

    pub(super) fn change(&mut self, client: &mut LocalReconnectSession, intent: LifetimeIntent) {
        let Some(snapshot) = self.snapshot.as_ref().filter(|_| !self.updating) else {
            return;
        };
        let sent = match &intent {
            LifetimeIntent::Availability(change)
                if change.epoch == snapshot.epoch
                    && change.expected_revision == snapshot.revision
                    && change.always_available != snapshot.always_available =>
            {
                client.change_lifetime_availability(change)
            }
            LifetimeIntent::Activity(change)
                if change.epoch == snapshot.epoch
                    && change.expected_revision == snapshot.revision
                    && change.activity != snapshot.activity =>
            {
                client.change_lifetime_activity(change)
            }
            _ => false,
        };
        if sent {
            self.updating = true;
            self.error = None;
        }
    }

    pub(super) fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>, open: bool) {
        let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        else {
            self.snapshot = None;
            if std::mem::take(&mut self.updating) && open {
                self.error = Some("The connection closed before confirming the lifetime setting.");
            }
            self.retry = None;
            return;
        };
        let reply = client.take_lifetime_reply();
        if let Some(reply) = reply {
            let updating = std::mem::take(&mut self.updating);
            if open {
                let epoch = client
                    .session()
                    .core()
                    .projection()
                    .map(|projection| &projection.confirmed().epoch);
                match reply {
                    Ok(snapshot) if epoch == Some(&snapshot.epoch) => {
                        if self.snapshot.as_deref() != Some(&snapshot) {
                            self.snapshot = Some(Arc::new(snapshot));
                        }
                        if self.error == Some(READ_ERROR) {
                            self.error = None;
                        }
                    }
                    Err(error) if updating => {
                        self.snapshot = None;
                        self.error = Some(if error.code == RpcErrorCode::Conflict {
                            "Lifetime settings changed. Review the current settings and try again."
                        } else {
                            "The runtime did not confirm the lifetime setting."
                        });
                    }
                    _ => {
                        self.snapshot = None;
                        self.error = Some(READ_ERROR);
                        self.retry = Some(Instant::now() + RETRY_DELAY);
                    }
                }
            }
        }
        if open && !self.updating && self.retry.is_none_or(|retry| retry <= Instant::now()) {
            self.retry = None;
            client.observe_lifetime(self.snapshot.as_deref().map(LifetimeSnapshot::cursor));
        }
    }
}

pub(super) fn render(
    screen: &LifetimeScreen,
    folder: &cate_desktop::DesktopWorkspace,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let theme = cx.theme();
    let status = match screen.snapshot.as_deref() {
        _ if screen.updating => "Saving workspace lifetime setting…",
        Some(snapshot) if snapshot.always_available => {
            "Workspace stays available between sessions."
        }
        Some(_) => "Workspace can stop when idle.",
        None => "Waiting for workspace lifetime settings…",
    };
    let section = div()
        .flex()
        .flex_col()
        .gap_1()
        .pt_2()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .id("workspace-lifetime-status")
                .role(Role::Label)
                .aria_value(status)
                .child(status),
        )
        .when_some(screen.error, |section, error| {
            section.child(div().text_color(theme.danger).child(error))
        });
    let Some(snapshot) = screen.snapshot.as_deref() else {
        return section.into_any_element();
    };

    let button = |id: &'static str, label: &'static str, intent: LifetimeIntent| {
        let folder = folder.to_owned();
        bind_button_action(
            Button::new(id).label(label).disabled(screen.updating),
            cx,
            move |view, _, cx| {
                view.request(
                    Request::Power {
                        folder: folder.clone(),
                        intent: PowerIntent::Lifetime(intent.clone()),
                    },
                    cx,
                );
            },
        )
    };
    let change_activity = |activity| {
        LifetimeIntent::Activity(LifetimeActivityChange {
            epoch: snapshot.epoch.clone(),
            expected_revision: snapshot.revision,
            activity,
        })
    };
    let mut commands = snapshot.activity;
    commands.commands = !commands.commands;
    let mut clients = snapshot.activity;
    clients.clients = !clients.clients;
    section
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(button(
                    "keep-workspace-available",
                    if snapshot.always_available {
                        "Allow Workspace to Stop When Idle"
                    } else {
                        "Keep Workspace Available"
                    },
                    LifetimeIntent::Availability(LifetimeChange {
                        epoch: snapshot.epoch.clone(),
                        expected_revision: snapshot.revision,
                        always_available: !snapshot.always_available,
                    }),
                ))
                .child(button(
                    "command-retention",
                    if commands.commands {
                        "Enable Command Retention"
                    } else {
                        "Disable Command Retention"
                    },
                    change_activity(commands),
                ))
                .child(button(
                    "attentive-keep-awake",
                    if clients.clients {
                        "Enable Attentive Keep-Awake"
                    } else {
                        "Disable Attentive Keep-Awake"
                    },
                    change_activity(clients),
                )),
        )
        .into_any_element()
}
