use super::{
    WorkspacesView, bind_button_action,
    worker::{Request, Screen},
};
use crate::native_ui::design::ui_px;
use cate_client::{ConnectionAttempt, ReconnectState};
use cate_desktop::{
    DesktopWorkspace, DirectAccessCommand, DirectAccessResponse, LocalReconnectSession,
};
use cate_model::EpochId;
use cate_protocol::{pairing::parse_direct_device_key, runtime_rpc as rpc};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Entity, InteractiveElement, IntoElement, Window,
    base::Disableable,
    component::{
        ActiveTheme,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    div,
    prelude::*,
};
use std::{num::NonZeroU64, sync::Arc};
use tokio::sync::oneshot;

#[derive(Clone, Default)]
pub(super) struct ShareScope(Arc<()>);

impl PartialEq for ShareScope {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct ShareScreen {
    pub open: bool,
    pub(super) scope: ShareScope,
    pub(super) access: Option<Arc<rpc::DirectAccessSnapshot>>,
    pub(super) network: Option<Arc<rpc::DirectNetworkSnapshot>>,
    busy: Option<&'static str>,
    notice: Option<String>,
    pub(super) confirming: Option<String>,
}

pub(super) enum ShareIntent {
    Toggle,
    ChangeNetwork {
        scope: ShareScope,
        bind: Option<String>,
    },
    Issue {
        scope: ShareScope,
        key: String,
        advertised: String,
        copy: oneshot::Sender<rpc::DirectInviteCode>,
    },
    CancelInvitation {
        scope: ShareScope,
        id: NonZeroU64,
    },
    AskRevoke {
        scope: ShareScope,
        key: String,
    },
    ConfirmRevoke {
        scope: ShareScope,
        key: String,
        confirmed: bool,
    },
}

enum Operation {
    Inspect,
    InspectNetwork,
    ChangeNetwork,
    Issue(oneshot::Sender<rpc::DirectInviteCode>),
    CancelInvitation,
    Revoke,
}

impl Operation {
    fn is_inspection(&self) -> bool {
        matches!(self, Self::Inspect | Self::InspectNetwork)
    }
}

#[derive(Default)]
pub(super) struct WorkspaceShare {
    screen: ShareScreen,
    connection: Option<(ConnectionAttempt, EpochId)>,
    pending: Option<Operation>,
    reload: bool,
    reload_network: bool,
}

impl WorkspaceShare {
    pub(super) fn screen(&self) -> &ShareScreen {
        &self.screen
    }

    pub(super) fn refresh(&mut self) {
        if self.screen.open && self.pending.is_none() {
            self.reload = true;
            self.reload_network = true;
        }
    }

    fn binding(&self) -> Option<(ConnectionAttempt, &EpochId)> {
        self.connection
            .as_ref()
            .map(|(attempt, epoch)| (*attempt, epoch))
    }

    pub(super) fn act(&mut self, client: Option<&mut LocalReconnectSession>, intent: ShareIntent) {
        if matches!(&intent, ShareIntent::Toggle) {
            if let Some(client) = client {
                client.cancel_direct_access();
            }
            self.reset(!self.screen.open);
            return;
        }

        let Some(client) = client else { return };
        let scope = match &intent {
            ShareIntent::ChangeNetwork { scope, .. }
            | ShareIntent::Issue { scope, .. }
            | ShareIntent::CancelInvitation { scope, .. }
            | ShareIntent::AskRevoke { scope, .. }
            | ShareIntent::ConfirmRevoke { scope, .. } => scope,
            ShareIntent::Toggle => unreachable!("toggle handled above"),
        };
        if !self.screen.open
            || scope != &self.screen.scope
            || self.binding() != live_binding(client)
            || self.screen.busy.is_some()
        {
            return;
        }
        if let ShareIntent::ChangeNetwork { bind, .. } = intent {
            if self.screen.confirming.is_some() {
                return;
            }
            let Some(network) = self
                .screen
                .network
                .as_ref()
                .filter(|network| network.can_change)
            else {
                return;
            };
            let (mode, busy) = if let Some(bind) = bind {
                let Ok(bind) = bind.trim().parse() else {
                    self.screen.notice = Some("Enter a Direct listen address with a port.".into());
                    return;
                };
                (
                    rpc::DirectNetworkMode::Direct { bind },
                    "Turning on Direct access…",
                )
            } else {
                (rpc::DirectNetworkMode::Off, "Turning off Direct access…")
            };
            let command = DirectAccessCommand::SetNetwork(rpc::DirectNetworkChange {
                epoch: network.epoch.clone(),
                expected_revision: network.revision,
                mode,
            });
            self.queue(client, command, Operation::ChangeNetwork, busy);
            return;
        }
        let Some(access) = self
            .screen
            .access
            .as_ref()
            .filter(|access| access.can_manage)
        else {
            return;
        };
        let (command, pending, busy) = match intent {
            ShareIntent::Issue {
                key,
                advertised,
                copy,
                ..
            } if access.pending_device.is_none() && self.screen.confirming.is_none() => {
                let key = key.trim();
                if parse_direct_device_key(key).is_none() {
                    self.screen.notice = Some("Enter the guest’s public device key.".into());
                    return;
                }
                let advertised_ip = if advertised.trim().is_empty() {
                    None
                } else if let Ok(address) = advertised.trim().parse() {
                    Some(address)
                } else {
                    self.screen.notice = Some("Enter a valid reachable IP address.".into());
                    return;
                };
                if advertised_ip.is_none()
                    && access
                        .bound
                        .is_some_and(|bound| bound.ip().is_unspecified())
                {
                    self.screen.notice = Some("Enter the IP address the guest can reach.".into());
                    return;
                }
                (
                    DirectAccessCommand::Invite(rpc::DirectInviteRequest {
                        epoch: access.epoch.clone(),
                        device_key: key.into(),
                        advertised_ip,
                    }),
                    Operation::Issue(copy),
                    "Creating invitation…",
                )
            }
            ShareIntent::CancelInvitation { id, .. }
                if access.pending_invitation_id == Some(id) =>
            {
                (
                    DirectAccessCommand::Cancel(rpc::DirectCancelInvitationRequest {
                        epoch: access.epoch.clone(),
                        id,
                    }),
                    Operation::CancelInvitation,
                    "Cancelling invitation…",
                )
            }
            ShareIntent::AskRevoke { key, .. } if access.approved_devices.contains(&key) => {
                self.screen.confirming = Some(key);
                return;
            }
            ShareIntent::ConfirmRevoke { key, confirmed, .. }
                if self.screen.confirming.as_ref() == Some(&key) =>
            {
                self.screen.confirming = None;
                if !confirmed || !access.approved_devices.contains(&key) {
                    return;
                }
                (
                    DirectAccessCommand::Revoke(rpc::DirectRevokeRequest {
                        epoch: access.epoch.clone(),
                        device_key: key,
                    }),
                    Operation::Revoke,
                    "Revoking access…",
                )
            }
            _ => return,
        };

        self.queue(client, command, pending, busy);
    }

    fn queue(
        &mut self,
        client: &mut LocalReconnectSession,
        command: DirectAccessCommand,
        pending: Operation,
        busy: &'static str,
    ) {
        if self.pending.as_ref().is_some_and(Operation::is_inspection) {
            client.cancel_direct_access();
            self.reload_network |= matches!(self.pending, Some(Operation::InspectNetwork));
            self.pending = None;
        }
        if self.pending.is_none() && client.request_direct_access(command) {
            self.pending = Some(pending);
            self.screen.notice = None;
            self.screen.busy = Some(busy);
        }
    }

    fn reset(&mut self, open: bool) {
        self.screen = ShareScreen {
            open,
            ..ShareScreen::default()
        };
        self.pending = None;
        self.reload = open;
        self.reload_network = open;
    }

    pub(super) fn reconcile(&mut self, mut client: Option<&mut LocalReconnectSession>) {
        let current = client.as_deref().and_then(live_binding);
        let connected = current.is_some();
        if current != self.binding() {
            self.connection = current.map(|(attempt, epoch)| (attempt, epoch.clone()));
            if let Some(client) = client.as_deref_mut() {
                client.cancel_direct_access();
            }
            self.reset(self.screen.open);
        }
        let Some(client) = client.filter(|_| connected && self.screen.open) else {
            return;
        };

        if let Some(result) = client.take_direct_access_reply()
            && let Some(pending) = self.pending.take()
        {
            self.screen.busy = None;
            self.reload |= !pending.is_inspection();
            match (pending, result) {
                (Operation::InspectNetwork, Ok(DirectAccessResponse::Network(snapshot))) => {
                    self.screen.network = Some(Arc::new(snapshot));
                }
                (Operation::ChangeNetwork, Ok(DirectAccessResponse::Network(snapshot))) => {
                    self.screen.network = Some(Arc::new(snapshot));
                    self.screen.access = None;
                    self.screen.confirming = None;
                    self.reload_network = false;
                }
                (Operation::Inspect, Ok(DirectAccessResponse::Snapshot(snapshot))) => {
                    if self.screen.confirming.as_ref().is_some_and(|key| {
                        !snapshot.can_manage || !snapshot.approved_devices.contains(key)
                    }) {
                        self.screen.confirming = None;
                    }
                    self.screen.access = Some(Arc::new(snapshot));
                }
                (Operation::Issue(copy), Ok(DirectAccessResponse::Invited(invite))) => {
                    let created = "Invitation created. It expires after two minutes.";
                    self.screen.notice = Some(match invite.same_network_problem {
                        Some(problem) => format!("{created} {}", problem.message()).into(),
                        None => created.into(),
                    });
                    let _ = copy.send(invite);
                }
                (Operation::Revoke, Ok(DirectAccessResponse::Revoked(_))) => {
                    self.screen.notice = Some("Device access revoked.".into());
                }
                (Operation::CancelInvitation, Ok(DirectAccessResponse::Cancelled(cancelled))) => {
                    self.screen.notice = Some(if cancelled {
                        "Invitation cancelled.".into()
                    } else {
                        "This invitation has already ended.".into()
                    });
                }
                (operation, Err(error)) => {
                    if matches!(operation, Operation::Inspect) {
                        self.screen.access = None;
                        self.screen.confirming = None;
                    }
                    if matches!(operation, Operation::InspectNetwork) {
                        self.screen.network = None;
                    }
                    if matches!(operation, Operation::ChangeNetwork) {
                        self.reload_network = true;
                    }
                    self.screen.notice = Some(error.message);
                }
                _ => {
                    self.screen.notice =
                        Some("The runtime returned an unexpected Share response.".into())
                }
            }
        }
        if self.reload_network
            && self.pending.is_none()
            && client.request_direct_access(DirectAccessCommand::InspectNetwork)
        {
            self.reload_network = false;
            self.pending = Some(Operation::InspectNetwork);
        }
        if self.reload
            && self.pending.is_none()
            && client.request_direct_access(DirectAccessCommand::Inspect)
        {
            self.reload = false;
            self.pending = Some(Operation::Inspect);
        }
    }
}

fn live_binding(client: &LocalReconnectSession) -> Option<(ConnectionAttempt, &EpochId)> {
    let ReconnectState::Live { attempt } = client.state() else {
        return None;
    };
    let scope = client.session().core().projection()?.confirmed();
    Some((attempt, &scope.epoch))
}

pub(super) struct ShareInputs {
    scope: ShareScope,
    bind: Entity<InputState>,
    key: Entity<InputState>,
    advertised: Entity<InputState>,
}

pub(super) fn render(
    inputs: &mut Option<ShareInputs>,
    screen: &ShareScreen,
    folder: &DesktopWorkspace,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> Option<AnyElement> {
    if !screen.open {
        *inputs = None;
        return None;
    }
    let mut panel = div()
        .id("workspace-share-panel")
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(cx.theme().border);
    if let Some(notice) = &screen.notice {
        panel = panel.child(notice.clone());
    }
    if let Some(busy) = screen.busy {
        panel = panel.child(busy);
    }
    let blocked = screen.busy.is_some();
    if (screen
        .network
        .as_ref()
        .is_some_and(|network| network.can_change)
        || screen
            .access
            .as_ref()
            .is_some_and(|access| access.can_manage))
        && inputs
            .as_ref()
            .is_none_or(|inputs| inputs.scope != screen.scope)
    {
        *inputs = Some(ShareInputs {
            scope: screen.scope.clone(),
            bind: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("IP address and port")
                    .validate(|value, _| value.len() <= 64 && !value.contains(['\n', '\r', '\0']))
            }),
            key: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Paste the guest’s public device key")
                    .validate(|value, _| value.len() <= 80 && !value.contains(['\n', '\r', '\0']))
            }),
            advertised: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Reachable IP address")
                    .validate(|value, _| value.len() <= 64 && !value.contains(['\n', '\r', '\0']))
            }),
        });
    }
    if let Some(network) = &screen.network {
        if let Some(bound) = network.bound {
            panel = panel.child(format!("Direct access is listening on {bound}."));
        } else if network.unavailable {
            panel = panel.child("The Direct listener is unavailable.");
        } else {
            panel = panel.child("Direct access is off on the host.");
        }
        if network.can_change {
            let owner = folder.clone();
            let scope = screen.scope.clone();
            let blocked = blocked || screen.confirming.is_some();
            let bind = if network.mode == rpc::DirectNetworkMode::Off {
                let bind = inputs
                    .as_ref()
                    .expect("Share inputs initialized")
                    .bind
                    .clone();
                panel = panel.child(Input::new(&bind).aria_label("Direct listen address and port"));
                Some(bind)
            } else {
                panel = panel.child("Turning off Direct access disconnects guests.");
                None
            };
            let button = if bind.is_some() {
                Button::new("share-enable-direct").label("Turn On Direct Access")
            } else {
                Button::new("share-disable-direct").label("Turn Off Direct Access")
            };
            panel = panel.child(bind_button_action(
                button.disabled(blocked),
                cx,
                move |view, _, cx| {
                    let bind = bind
                        .as_ref()
                        .map(|input| input.read(cx).value().to_string());
                    view.request(
                        Request::Share {
                            folder: owner.clone(),
                            intent: ShareIntent::ChangeNetwork {
                                scope: scope.clone(),
                                bind,
                            },
                        },
                        cx,
                    );
                },
            ));
        }
    }
    let Some(access) = &screen.access else {
        if screen.network.is_none() {
            panel = panel.child("Checking Direct workspace access…");
        }
        return Some(panel.into_any_element());
    };
    if access.bound.is_none() {
        return Some(panel.into_any_element());
    }
    if access.can_manage {
        let inputs = inputs.as_ref().expect("Share inputs were initialized");
        let key = inputs.key.clone();
        let advertised = screen
            .network
            .as_ref()
            .is_none_or(|network| !network.can_change)
            .then(|| inputs.advertised.clone());
        panel = panel
            .child("Invited devices gain workspace access as this machine user.")
            .child(Input::new(&inputs.key).aria_label("Guest device key"));
        if let Some(advertised) = &advertised {
            panel = panel.child(Input::new(advertised).aria_label("Reachable IP address"));
        }
        let owner = folder.clone();
        let scope = screen.scope.clone();
        panel = panel.child(bind_button_action(
            Button::new("share-create-invitation")
                .label("Create and Copy Invitation")
                .primary()
                .disabled(
                    blocked || access.pending_device.is_some() || screen.confirming.is_some(),
                ),
            cx,
            move |view, _, cx| {
                if view.share_copy_task.is_some() {
                    return;
                }
                let (copy, issued) = oneshot::channel();
                view.request(
                    Request::Share {
                        folder: owner.clone(),
                        intent: ShareIntent::Issue {
                            scope: scope.clone(),
                            key: key.read(cx).value().to_string(),
                            advertised: advertised.as_ref().map_or_else(String::new, |input| {
                                input.read(cx).value().to_string()
                            }),
                            copy,
                        },
                    },
                    cx,
                );
                let owner = owner.clone();
                let scope = scope.clone();
                view.share_copy_task = Some(cx.spawn(async move |view, cx| {
                    let invite = issued.await;
                    let _ = view.update(cx, |view, cx| {
                        view.share_copy_task = None;
                        if let Ok(invite) = invite
                            && matches!(&view.snapshot.screen,
                                    Screen::Workspace { folder, share, .. }
                                        if folder == &owner && share.open && share.scope == scope)
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(invite.code.clone()));
                        }
                    });
                }));
            },
        ));
    }
    if let Some(device) = &access.pending_device {
        let mut row = div().flex().items_center().gap_2().child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(format!("Invitation pending for {device}")),
        );
        if let Some(id) = access.pending_invitation_id.filter(|_| access.can_manage) {
            let owner = folder.clone();
            let scope = screen.scope.clone();
            row = row.child(bind_button_action(
                Button::new("share-cancel-invitation")
                    .label("Cancel Invitation")
                    .disabled(blocked),
                cx,
                move |view, _, cx| {
                    view.share_copy_task = None;
                    view.request(
                        Request::Share {
                            folder: owner.clone(),
                            intent: ShareIntent::CancelInvitation {
                                scope: scope.clone(),
                                id,
                            },
                        },
                        cx,
                    );
                },
            ));
        }
        panel = panel.child(row);
    }
    if access.approved_devices.is_empty() {
        return Some(
            panel
                .child("No devices have Direct access.")
                .into_any_element(),
        );
    }
    let mut devices = div()
        .id("workspace-share-device-list")
        .flex()
        .flex_col()
        .gap_2()
        .max_h(ui_px(180.0))
        .overflow_y_scroll();
    for (index, device) in access.approved_devices.iter().enumerate() {
        let row = div()
            .flex()
            .gap_2()
            .items_center()
            .child(div().min_w_0().flex_1().truncate().child(device.clone()));
        devices = devices.child(if access.can_manage {
            if screen.confirming.as_ref() == Some(device) {
                row.child("Disconnect this device and revoke access?")
                    .children([("Revoke Access", true), ("Cancel", false)].map(
                        |(label, confirmed)| {
                            let owner = folder.clone();
                            let key = device.clone();
                            let scope = screen.scope.clone();
                            bind_button_action(
                                Button::new((label, index)).label(label),
                                cx,
                                move |view, _, cx| {
                                    view.request(
                                        Request::Share {
                                            folder: owner.clone(),
                                            intent: ShareIntent::ConfirmRevoke {
                                                scope: scope.clone(),
                                                key: key.clone(),
                                                confirmed,
                                            },
                                        },
                                        cx,
                                    );
                                },
                            )
                        },
                    ))
            } else {
                let owner = folder.clone();
                let key = device.clone();
                let scope = screen.scope.clone();
                row.child(bind_button_action(
                    Button::new(("share-ask-revoke", index))
                        .label("Revoke")
                        .disabled(blocked || screen.confirming.is_some()),
                    cx,
                    move |view, _, cx| {
                        view.request(
                            Request::Share {
                                folder: owner.clone(),
                                intent: ShareIntent::AskRevoke {
                                    scope: scope.clone(),
                                    key: key.clone(),
                                },
                            },
                            cx,
                        )
                    },
                ))
            }
        } else {
            row
        });
    }
    Some(panel.child(devices).into_any_element())
}
