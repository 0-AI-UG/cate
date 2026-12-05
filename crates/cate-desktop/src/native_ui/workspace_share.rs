//! Share (legacy `ShareDialog`, `PairingCode`, `WorkspaceDevices`): who can
//! join the workspace, a one-time code for the next device (each one
//! confirmed first), and the devices that joined. Picking wider access is the
//! person's consent; narrower access asks first, since it cuts devices off.
//!
//! "Host computer only" is Direct access off and "Nearby only" is the Direct
//! listener on this machine's local network address. "Anywhere" needs Cate
//! Connect, which the native runtime does not have yet: choosing it fails.

use super::{
    WorkspacesView, bind_button_action,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{TEXT_MD, TEXT_XS},
        ui_px,
    },
    worker::Request,
};
use cate_client::{ConnectionAttempt, ReconnectState};
use cate_desktop::{
    DesktopWorkspace, DirectAccessCommand, DirectAccessResponse, LocalReconnectSession,
};
use cate_model::EpochId;
use cate_protocol::runtime_rpc::{self as rpc, SameNetworkProblem};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, FontWeight, InteractiveElement, IntoElement, Role, Task,
    base::Disableable,
    component::{ActiveTheme, Selectable, Sizable, button::ButtonVariants},
    div,
    prelude::*,
};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket},
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// How long a code works (the runtime's invitation lifetime).
const CODE_LIFETIME: Duration = Duration::from_secs(120);
const ANYWHERE_UNAVAILABLE: &str = "Anywhere access is not available yet.";

#[derive(Clone, Default)]
pub(super) struct ShareScope(Arc<()>);

impl PartialEq for ShareScope {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Who can join (legacy `RuntimeNetwork`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    HostOnly,
    Nearby,
    Anywhere,
}

impl Access {
    const ALL: [(Self, &'static str, &'static str); 3] = [
        (
            Self::HostOnly,
            "Host computer only",
            "Only the machine the workspace runs on can open it.",
        ),
        (
            Self::Nearby,
            "Nearby only",
            "Paired devices can join while they are on the same network.",
        ),
        (
            Self::Anywhere,
            "Anywhere",
            "Invited devices can join from any network.",
        ),
    ];

    fn of(mode: rpc::DirectNetworkMode) -> Self {
        match mode {
            rpc::DirectNetworkMode::Off => Self::HostOnly,
            rpc::DirectNetworkMode::Direct { .. } => Self::Nearby,
        }
    }
}

/// The code shown for the next device to join with.
#[derive(Clone, PartialEq)]
pub(super) struct ShownCode {
    pub id: NonZeroU64,
    pub code: Arc<Zeroizing<String>>,
    issued: Instant,
    problem: Option<SameNetworkProblem>,
}

impl ShownCode {
    fn seconds_left(&self) -> u64 {
        CODE_LIFETIME
            .saturating_sub(self.issued.elapsed())
            .as_secs_f64()
            .ceil() as u64
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct ShareScreen {
    pub open: bool,
    pub(super) scope: ShareScope,
    pub(super) access: Option<Arc<rpc::DirectAccessSnapshot>>,
    pub(super) network: Option<Arc<rpc::DirectNetworkSnapshot>>,
    busy: bool,
    pub(super) error: Option<String>,
    /// The device whose Remove waits for confirmation.
    pub(super) removing: Option<String>,
    /// The narrower access waiting for confirmation.
    pub(super) narrowing: Option<Access>,
    pub(super) code: Option<ShownCode>,
}

impl ShareScreen {
    pub(super) fn current(&self) -> Option<Access> {
        self.network
            .as_ref()
            .map(|network| Access::of(network.mode))
    }
}

pub(super) enum ShareIntent {
    Toggle,
    /// A choice of who can join. `bind` is this machine's local network
    /// address for Nearby only, if it has one.
    Choose {
        scope: ShareScope,
        access: Access,
        bind: Option<SocketAddr>,
    },
    ConfirmNarrowing {
        scope: ShareScope,
        confirmed: bool,
    },
    /// Create Invite, pressed under the warning that whoever joins can use
    /// this machine as its user: the confirmation the runtime requires for
    /// each code. With access off, `bind` turns on Nearby only first.
    CreateInvite {
        scope: ShareScope,
        bind: Option<SocketAddr>,
    },
    /// New code: the shown code ends and the next one is confirmed again.
    NewCode {
        scope: ShareScope,
    },
    AskRemove {
        scope: ShareScope,
        key: String,
    },
    ConfirmRemove {
        scope: ShareScope,
        key: String,
        confirmed: bool,
    },
}

enum Operation {
    Inspect,
    InspectNetwork,
    ChangeNetwork,
    Invite,
    Cancel,
    Remove,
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
    /// Create Invite was pressed: a code follows once access allows it.
    inviting: bool,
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
            ShareIntent::Choose { scope, .. }
            | ShareIntent::ConfirmNarrowing { scope, .. }
            | ShareIntent::CreateInvite { scope, .. }
            | ShareIntent::NewCode { scope }
            | ShareIntent::AskRemove { scope, .. }
            | ShareIntent::ConfirmRemove { scope, .. } => scope,
            ShareIntent::Toggle => unreachable!("toggle handled above"),
        };
        if !self.screen.open
            || scope != &self.screen.scope
            || self.binding() != live_binding(client)
            || self.screen.busy
        {
            return;
        }
        match intent {
            ShareIntent::Choose { access, bind, .. } => self.choose(client, access, bind),
            ShareIntent::ConfirmNarrowing { confirmed, .. } => {
                if self.screen.narrowing.take() == Some(Access::HostOnly) && confirmed {
                    self.set_network(client, rpc::DirectNetworkMode::Off);
                }
            }
            ShareIntent::CreateInvite { bind, .. } => {
                if self.inviting || self.screen.code.is_some() {
                    return;
                }
                self.screen.error = None;
                self.inviting = true;
                if self.screen.current() == Some(Access::HostOnly) {
                    // Legacy: confirming turns on same-network access first.
                    match bind {
                        Some(bind) => {
                            self.set_network(client, rpc::DirectNetworkMode::Direct { bind })
                        }
                        None => self.fail_invite(SameNetworkProblem::NoPrivateAddress.message()),
                    }
                } else {
                    self.advance_invite(client);
                }
            }
            ShareIntent::NewCode { .. } => {
                let Some(shown) = self.screen.code.take() else {
                    return;
                };
                if let Some(access) = &self.screen.access
                    && access.pending_invitation_id == Some(shown.id)
                {
                    let command = DirectAccessCommand::Cancel(rpc::DirectCancelInvitationRequest {
                        epoch: access.epoch.clone(),
                        id: shown.id,
                    });
                    self.queue(client, command, Operation::Cancel);
                }
            }
            ShareIntent::AskRemove { key, .. } => {
                if self.screen.access.as_ref().is_some_and(|access| {
                    access.can_manage && access.approved_devices.contains(&key)
                }) {
                    self.screen.removing = Some(key);
                }
            }
            ShareIntent::ConfirmRemove { key, confirmed, .. } => {
                if self.screen.removing.as_ref() != Some(&key) {
                    return;
                }
                self.screen.removing = None;
                let Some(access) = self.screen.access.as_ref().filter(|access| {
                    confirmed && access.can_manage && access.approved_devices.contains(&key)
                }) else {
                    return;
                };
                let command = DirectAccessCommand::Revoke(rpc::DirectRevokeRequest {
                    epoch: access.epoch.clone(),
                    device_key: key,
                });
                self.queue(client, command, Operation::Remove);
            }
            ShareIntent::Toggle => unreachable!("toggle handled above"),
        }
    }

    /// Legacy `changeNetwork`: wider access at once, narrower after asking.
    fn choose(
        &mut self,
        client: &mut LocalReconnectSession,
        access: Access,
        bind: Option<SocketAddr>,
    ) {
        let Some(current) = self.screen.current() else {
            return;
        };
        if access == current
            || !self
                .screen
                .network
                .as_ref()
                .is_some_and(|network| network.can_change)
        {
            return;
        }
        self.screen.error = None;
        self.screen.narrowing = None;
        match access {
            Access::Anywhere => self.screen.error = Some(ANYWHERE_UNAVAILABLE.into()),
            Access::HostOnly => self.screen.narrowing = Some(Access::HostOnly),
            Access::Nearby => match bind {
                Some(bind) => self.set_network(client, rpc::DirectNetworkMode::Direct { bind }),
                None => {
                    self.screen.error = Some(SameNetworkProblem::NoPrivateAddress.message().into())
                }
            },
        }
    }

    fn set_network(&mut self, client: &mut LocalReconnectSession, mode: rpc::DirectNetworkMode) {
        let Some(network) = self
            .screen
            .network
            .as_ref()
            .filter(|network| network.can_change)
        else {
            return;
        };
        let command = DirectAccessCommand::SetNetwork(rpc::DirectNetworkChange {
            epoch: network.epoch.clone(),
            expected_revision: network.revision,
            mode,
        });
        self.queue(client, command, Operation::ChangeNetwork);
    }

    /// The next step toward the code Create Invite asked for: end a code
    /// still pending, then ask for a new one.
    fn advance_invite(&mut self, client: &mut LocalReconnectSession) {
        if !self.inviting || self.pending.is_some() || self.reload || self.reload_network {
            return;
        }
        let Some(access) = self.screen.access.clone() else {
            return;
        };
        if !access.can_manage || access.bound.is_none() {
            self.fail_invite("Could not create a pairing code.");
            return;
        }
        let (command, operation) = match access.pending_invitation_id {
            Some(id) => (
                DirectAccessCommand::Cancel(rpc::DirectCancelInvitationRequest {
                    epoch: access.epoch.clone(),
                    id,
                }),
                Operation::Cancel,
            ),
            None => (
                DirectAccessCommand::Invite(rpc::DirectInviteRequest {
                    epoch: access.epoch.clone(),
                    acknowledged: true,
                    advertised_ip: None,
                }),
                Operation::Invite,
            ),
        };
        self.queue(client, command, operation);
    }

    fn fail_invite(&mut self, error: &str) {
        self.inviting = false;
        self.screen.error = Some(error.into());
    }

    fn queue(
        &mut self,
        client: &mut LocalReconnectSession,
        command: DirectAccessCommand,
        pending: Operation,
    ) {
        if self.pending.as_ref().is_some_and(Operation::is_inspection) {
            client.cancel_direct_access();
            self.reload_network |= matches!(self.pending, Some(Operation::InspectNetwork));
            self.reload |= matches!(self.pending, Some(Operation::Inspect));
            self.pending = None;
        }
        if self.pending.is_none() && client.request_direct_access(command) {
            self.pending = Some(pending);
            self.screen.busy = true;
        }
    }

    fn reset(&mut self, open: bool) {
        self.screen = ShareScreen {
            open,
            ..ShareScreen::default()
        };
        self.pending = None;
        self.inviting = false;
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
            self.screen.busy = false;
            self.reload |= !pending.is_inspection();
            match (pending, result) {
                (Operation::InspectNetwork, Ok(DirectAccessResponse::Network(snapshot))) => {
                    if self
                        .screen
                        .current()
                        .is_some_and(|access| access != Access::of(snapshot.mode))
                    {
                        // A code carries the access it was made for.
                        self.screen.code = None;
                    }
                    self.screen.network = Some(Arc::new(snapshot));
                }
                (Operation::ChangeNetwork, Ok(DirectAccessResponse::Network(snapshot))) => {
                    self.screen.network = Some(Arc::new(snapshot));
                    self.screen.access = None;
                    self.screen.removing = None;
                    self.screen.code = None;
                    self.reload_network = false;
                }
                (Operation::Inspect, Ok(DirectAccessResponse::Snapshot(snapshot))) => {
                    if self.screen.removing.as_ref().is_some_and(|key| {
                        !snapshot.can_manage || !snapshot.approved_devices.contains(key)
                    }) {
                        self.screen.removing = None;
                    }
                    self.screen.access = Some(Arc::new(snapshot));
                }
                (Operation::Invite, Ok(DirectAccessResponse::Invited(invite))) => {
                    self.inviting = false;
                    self.screen.code = Some(ShownCode {
                        id: invite.id,
                        code: Arc::new(Zeroizing::new(invite.code.clone())),
                        issued: Instant::now(),
                        problem: invite.same_network_problem,
                    });
                }
                (Operation::Remove, Ok(DirectAccessResponse::Revoked(_)))
                | (Operation::Cancel, Ok(DirectAccessResponse::Cancelled(_))) => {}
                (operation, Err(error)) => {
                    match operation {
                        Operation::Inspect => {
                            self.screen.access = None;
                            self.screen.removing = None;
                        }
                        Operation::InspectNetwork => self.screen.network = None,
                        Operation::ChangeNetwork => self.reload_network = true,
                        Operation::Invite | Operation::Cancel | Operation::Remove => {}
                    }
                    self.inviting = false;
                    self.screen.error = Some(error.message);
                }
                _ => {
                    self.inviting = false;
                    self.screen.error =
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
        self.advance_invite(client);
    }
}

fn live_binding(client: &LocalReconnectSession) -> Option<(ConnectionAttempt, &EpochId)> {
    let ReconnectState::Live { attempt } = client.state() else {
        return None;
    };
    let scope = client.session().core().projection()?.confirmed();
    Some((attempt, &scope.epoch))
}

/// This machine's address on its local network with a free port, for the
/// Direct listener of Nearby only; a development run may name one instead.
fn same_network_bind() -> Option<SocketAddr> {
    if let Some(bind) = super::settings::same_network_bind() {
        return Some(bind);
    }
    // Connecting a UDP socket sends nothing; it picks the outgoing interface.
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = probe.local_addr().ok()?.ip();
    let local = matches!(ip, IpAddr::V4(v4) if v4.is_private() || v4.is_link_local());
    if !local {
        return None;
    }
    let port = TcpListener::bind((ip, 0)).ok()?.local_addr().ok()?.port();
    Some(SocketAddr::new(ip, port))
}

/// What the dialog keeps for itself: the countdown's repaint and when the
/// code was copied.
pub(super) struct ShareLocal {
    scope: ShareScope,
    ticker: Option<Task<()>>,
    copied: Option<Instant>,
}

pub(super) fn render(
    local: &mut Option<ShareLocal>,
    screen: &ShareScreen,
    folder: &DesktopWorkspace,
    cx: &mut Context<WorkspacesView>,
) -> Option<AnyElement> {
    if !screen.open {
        *local = None;
        return None;
    }
    if local
        .as_ref()
        .is_none_or(|local| local.scope != screen.scope)
    {
        *local = Some(ShareLocal {
            scope: screen.scope.clone(),
            ticker: None,
            copied: None,
        });
    }
    let state = local.as_mut().expect("Share state initialized");
    let counting = screen
        .code
        .as_ref()
        .is_some_and(|code| code.seconds_left() > 0);
    if !counting {
        state.ticker = None;
    } else if state.ticker.is_none() {
        state.ticker = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }
    let copied = state
        .copied
        .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
    let theme = cx.cate().app.clone();
    let send = {
        let folder = folder.clone();
        move |view: &mut WorkspacesView, intent, cx: &mut Context<WorkspacesView>| {
            view.request(
                Request::Share {
                    folder: folder.clone(),
                    intent,
                },
                cx,
            )
        }
    };
    let current = screen.current();
    let can_change = screen
        .network
        .as_ref()
        .is_some_and(|network| network.can_change);
    let blocked = screen.busy || screen.narrowing.is_some();

    let mut choices = div()
        .id("share-access")
        .role(Role::Group)
        .aria_label("Who can join")
        .flex()
        .flex_col()
        .gap_px();
    for (access, label, detail) in Access::ALL {
        let on = current == Some(access);
        let send = send.clone();
        let scope = screen.scope.clone();
        choices = choices.child(bind_button_action(
            gpui_kit::component::button::Button::new(label)
                .ghost()
                .w_full()
                .selected(on)
                .accessibility_label(label)
                .disabled(!can_change || blocked)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .items_start()
                                .child(
                                    div()
                                        .text_size(ui_px(TEXT_MD))
                                        .text_color(theme.text_primary)
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .text_size(ui_px(TEXT_XS))
                                        .text_color(theme.text_muted)
                                        .truncate()
                                        .child(detail),
                                ),
                        )
                        .child(
                            div()
                                .w(ui_px(16.0))
                                .flex_none()
                                .when(on, |mark| mark.child(design::icon(Glyph::Check))),
                        ),
                ),
            cx,
            move |view, _, cx| {
                let bind = (access == Access::Nearby).then(same_network_bind).flatten();
                send(
                    view,
                    ShareIntent::Choose {
                        scope: scope.clone(),
                        access,
                        bind,
                    },
                    cx,
                )
            },
        ));
    }
    if screen.narrowing == Some(Access::HostOnly) {
        let confirm = |id: &'static str, label: &'static str, confirmed: bool| {
            let send = send.clone();
            let scope = screen.scope.clone();
            let button = if confirmed {
                design::primary_button(id, label)
            } else {
                design::button(id, label)
            };
            bind_button_action(button.small(), cx, move |view, _, cx| {
                send(
                    view,
                    ShareIntent::ConfirmNarrowing {
                        scope: scope.clone(),
                        confirmed,
                    },
                    cx,
                )
            })
        };
        choices = choices.child(
            div()
                .id("share-narrowing")
                .role(Role::Alert)
                .mt_1()
                .px_2p5()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(cx.theme().warning)
                        .child("Every paired device disconnects, this one too if it reaches the workspace that way. Only someone on its machine can turn network access back on. Continue?"),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(confirm("share-keep-access", "Cancel", false))
                        .child(confirm("share-narrow-access", "Continue", true)),
                ),
        );
    }
    if let Some(problem) = screen
        .code
        .as_ref()
        .and_then(|code| code.problem)
        .filter(|_| current == Some(Access::Nearby))
    {
        choices = choices.child(
            div()
                .id("share-same-network-problem")
                .role(Role::Alert)
                .mt_1()
                .px_2p5()
                .text_size(ui_px(TEXT_XS))
                .text_color(cx.theme().warning)
                .child(problem.message()),
        );
    }

    let code = match &screen.code {
        None => {
            let can_invite = match current {
                Some(Access::HostOnly) => can_change,
                Some(_) => screen
                    .access
                    .as_ref()
                    .is_some_and(|access| access.can_manage && access.bound.is_some()),
                None => false,
            };
            let create = {
                let send = send.clone();
                let scope = screen.scope.clone();
                let off = current == Some(Access::HostOnly);
                bind_button_action(
                    design::primary_button("share-create-invite", "Create Invite")
                        .disabled(!can_invite || blocked),
                    cx,
                    move |view, _, cx| {
                        let bind = off.then(same_network_bind).flatten();
                        send(
                            view,
                            ShareIntent::CreateInvite {
                                scope: scope.clone(),
                                bind,
                            },
                            cx,
                        )
                    },
                )
            };
            let cancel = {
                let send = send.clone();
                bind_button_action(
                    design::button("share-cancel", "Cancel"),
                    cx,
                    move |view, _, cx| send(view, ShareIntent::Toggle, cx),
                )
            };
            div()
                .id("share-confirm")
                .role(Role::Group)
                .aria_label("Confirm sharing")
                .mx_2p5()
                .px_4()
                .py_3p5()
                .flex()
                .flex_col()
                .gap_3()
                .rounded(ui_px(12.0))
                .bg(theme.hover)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(ui_px(TEXT_MD))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_primary)
                                .child("Anyone who joins can use this computer as you"),
                        )
                        .child(
                            div()
                                .text_size(ui_px(TEXT_XS))
                                .text_color(theme.text_muted)
                                .child(format!(
                                    "Full access to commands, files and local services. Only invite people you trust.{}",
                                    if current == Some(Access::HostOnly) {
                                        " Turns on same-network access first."
                                    } else {
                                        ""
                                    }
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(cancel)
                        .child(create),
                )
                .children(error_line(screen, cx))
                .into_any_element()
        }
        Some(shown) => {
            let left = shown.seconds_left();
            let expired = left == 0;
            let copy = {
                let code = Arc::clone(&shown.code);
                bind_button_action(
                    design::icon_button(
                        "share-copy-code",
                        if copied { Glyph::Check } else { Glyph::Files },
                        if copied {
                            "Copied"
                        } else {
                            "Copy pairing code"
                        },
                    )
                    .xsmall()
                    .disabled(expired),
                    cx,
                    move |view, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(code.as_str().to_owned()));
                        if let Some(local) = &mut view.share_local {
                            local.copied = Some(Instant::now());
                        }
                        cx.notify();
                    },
                )
            };
            let renew = {
                let send = send.clone();
                let scope = screen.scope.clone();
                let button = if expired {
                    design::primary_button("share-new-code", "New code")
                } else {
                    design::button("share-new-code", "New code")
                };
                bind_button_action(
                    button
                        .small()
                        .icon(design::icon(Glyph::RefreshCw))
                        .disabled(screen.busy),
                    cx,
                    move |view, _, cx| {
                        send(
                            view,
                            ShareIntent::NewCode {
                                scope: scope.clone(),
                            },
                            cx,
                        )
                    },
                )
            };
            div()
                .id("share-code")
                .role(Role::Group)
                .aria_label("Pairing code")
                .mx_2p5()
                .p_3p5()
                .flex()
                .flex_col()
                .gap_2()
                .rounded(ui_px(12.0))
                .bg(theme.hover)
                .child(
                    div()
                        .text_size(ui_px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child("Invite to this workspace"),
                )
                .child(
                    div()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child("On the other device, type the code under \"Join Workspace\"."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("share-code-text")
                                .role(Role::Label)
                                .aria_label(shown.code.as_str().to_owned())
                                .min_w_0()
                                .flex_1()
                                .font_family("monospace")
                                .text_size(ui_px(TEXT_MD))
                                .text_color(if expired {
                                    theme.text_muted
                                } else {
                                    theme.text_primary
                                })
                                .when(expired, |code| code.line_through())
                                .child(shown.code.as_str().to_owned()),
                        )
                        .child(copy),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .text_size(ui_px(TEXT_XS))
                                .text_color(if expired {
                                    cx.theme().danger
                                } else {
                                    theme.text_muted
                                })
                                .child(if expired {
                                    "Expired.".to_owned()
                                } else {
                                    format!(
                                        "Works once. Expires in {}:{:02}.",
                                        left / 60,
                                        left % 60
                                    )
                                }),
                        )
                        .child(renew),
                )
                .children(error_line(screen, cx))
                .into_any_element()
        }
    };

    Some(
        div()
            .id("workspace-share-panel")
            .flex()
            .flex_col()
            .gap_4()
            .px_2()
            .pt_1()
            .pb_3()
            .child(choices)
            .child(code)
            .child(devices(screen, &send, cx))
            .into_any_element(),
    )
}

fn error_line(screen: &ShareScreen, cx: &Context<WorkspacesView>) -> Option<AnyElement> {
    screen.error.as_ref().map(|error| {
        div()
            .id("share-error")
            .role(Role::Alert)
            .text_size(ui_px(TEXT_XS))
            .text_color(cx.theme().danger)
            .child(error.clone())
            .into_any_element()
    })
}

/// Legacy `WorkspaceDevices`: every device with access, each removable.
fn devices(
    screen: &ShareScreen,
    send: &(impl Fn(&mut WorkspacesView, ShareIntent, &mut Context<WorkspacesView>) + Clone + 'static),
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let listed = screen
        .access
        .as_ref()
        .map(|access| &access.approved_devices);
    let can_manage = screen
        .access
        .as_ref()
        .is_some_and(|access| access.can_manage);
    let mut list = div()
        .id("share-devices")
        .role(Role::List)
        .aria_label("Devices")
        .flex()
        .flex_col()
        .max_h(ui_px(180.0))
        .overflow_y_scroll();
    for (index, device) in listed.into_iter().flatten().enumerate() {
        let remove_label = format!("Remove {device}");
        let mut row = div().flex().items_center().gap_3().py_2().child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(ui_px(TEXT_MD))
                        .text_color(theme.text_primary)
                        .child(device.clone()),
                )
                .child(
                    div()
                        .text_size(ui_px(11.0))
                        .text_color(theme.text_muted)
                        .child("Has access"),
                ),
        );
        if can_manage && screen.removing.as_ref() != Some(device) {
            let send = send.clone();
            let scope = screen.scope.clone();
            let key = device.clone();
            row = row.child(bind_button_action(
                design::icon_button(("share-remove-device", index), Glyph::Close, remove_label)
                    .xsmall()
                    .disabled(screen.busy || screen.removing.is_some()),
                cx,
                move |view, _, cx| {
                    send(
                        view,
                        ShareIntent::AskRemove {
                            scope: scope.clone(),
                            key: key.clone(),
                        },
                        cx,
                    )
                },
            ));
        }
        list = list.child(row);
        if screen.removing.as_ref() == Some(device) {
            let answer = |label: &'static str, confirmed: bool| {
                let send = send.clone();
                let scope = screen.scope.clone();
                let key = device.clone();
                let button = if confirmed {
                    design::primary_button((label, index), label)
                } else {
                    design::button((label, index), label)
                };
                bind_button_action(button.small(), cx, move |view, _, cx| {
                    send(
                        view,
                        ShareIntent::ConfirmRemove {
                            scope: scope.clone(),
                            key: key.clone(),
                            confirmed,
                        },
                        cx,
                    )
                })
            };
            list = list.child(
                div()
                    .id(("share-removing", index))
                    .role(Role::Alert)
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_secondary)
                            .child(format!(
                                "Remove \"{device}\"? It can no longer open this workspace until it pairs again."
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(answer("Cancel", false))
                            .child(answer("Remove", true)),
                    ),
            );
        }
    }
    let count = listed.map_or(0, Vec::len);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .px_2p5()
        .pt_1()
        .child(
            div()
                .flex()
                .gap_1p5()
                .text_size(ui_px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text_muted)
                .child("Devices with access")
                .when(count > 0, |title| {
                    title.child(
                        div()
                            .font_weight(FontWeight::NORMAL)
                            .child(count.to_string()),
                    )
                }),
        )
        .when(listed.is_some_and(Vec::is_empty), |section| {
            section.child(
                div()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("No device has opened this workspace."),
            )
        })
        .child(list)
        .into_any_element()
}
