//! Share (legacy `ShareDialog`, `PairingCode`, `WorkspaceDevices`): who can
//! join the workspace, an invite (a one-time link as a QR and as text), and
//! the devices with access. Picking wider access, or an invite, is the
//! person's consent; narrower access asks first, since it cuts devices off.
//!
//! "Host computer only" is Direct access off and "Nearby" is the Direct
//! listener on this machine's local network address. "Anywhere" also registers
//! the workspace with Cate Connect; the runtime says how that goes.

use super::{
    WorkspacesView, bind_button_action,
    computer_settings::ComputerIntent,
    design::{
        self, ActiveCateTheme, Glyph, ListKey, ListNav, Tipped,
        metrics::{TEXT_MD, TEXT_XS},
        ui_px,
    },
    worker::Request,
};
use cate_desktop::{ComputerLink, DirectAccessCommand, DirectAccessResponse};
use cate_foundation::device_id;
use cate_model::EpochId;
use cate_protocol::{
    pairing::{PAIRING_WEB_LINK, parse_direct_device_key},
    runtime_rpc::{self as rpc, SameNetworkProblem},
};
use gpui_kit::{
    AnyElement, Bounds, ClipboardItem, Context, InteractiveElement, IntoElement, KeyDownEvent,
    PromptLevel, Role, Task, Window,
    base::Disableable,
    black, canvas,
    component::{
        ActiveTheme, Selectable, Sizable,
        button::{Button, ButtonVariants},
    },
    div, fill, point,
    prelude::*,
    px, size, white,
};
use qrcodegen::{QrCode, QrCodeEcc};
use std::{
    net::SocketAddr,
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

/// How long a code works (the runtime's invitation lifetime).
const CODE_LIFETIME: Duration = Duration::from_secs(120);

#[derive(Clone, Default)]
pub(super) struct ShareScope(Arc<()>);

impl PartialEq for ShareScope {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The devices of the computer that are there now.
pub(super) struct Here {
    pub this_computer: bool,
    pub own: String,
    pub others: Vec<String>,
}

/// Who can join (legacy `RuntimeNetwork`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    HostOnly,
    Nearby,
    Anywhere,
}

/// What narrower access asks first.
const LEAVES_ALL: &str = "Every paired device disconnects, this one too if it reaches the computer that way. Only someone on that computer can turn network access back on. Continue?";
const LEAVES_DISTANT: &str = "Paired devices that are not on the same network disconnect, this one too if it reaches the computer that way. Only someone on that computer can turn network access back on. Continue?";

impl Access {
    const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::HostOnly, "Off", "no paired devices"),
        (Self::Nearby, "Nearby", "same network"),
        (Self::Anywhere, "Anywhere", "any network"),
    ];

    fn of(mode: rpc::DirectNetworkMode) -> Self {
        match mode {
            rpc::DirectNetworkMode::Off => Self::HostOnly,
            rpc::DirectNetworkMode::Direct { .. } => Self::Nearby,
            rpc::DirectNetworkMode::Connect => Self::Anywhere,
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
    /// Opens Cate on the device that scans or follows it. The code stays in
    /// the fragment, which no browser sends.
    pub(super) fn link(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("{PAIRING_WEB_LINK}{}", self.code.as_str()))
    }

    fn expired(&self) -> bool {
        self.seconds_left() == 0
    }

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
    /// Whether the invite row is open.
    pub(super) invite: bool,
    pub(super) code: Option<ShownCode>,
}

impl ShareScreen {
    pub(super) fn current(&self) -> Option<Access> {
        self.network
            .as_ref()
            .map(|network| Access::of(network.mode))
    }

    /// Whether the computer knows a Cate Connect service, without which nobody
    /// can join from anywhere and the code's link leads nowhere.
    fn has_connect(&self) -> bool {
        self.network
            .as_ref()
            .is_some_and(|network| network.connect != rpc::ConnectState::NotSetUp)
    }

    /// The choices of who can connect. One that is chosen always shows.
    fn offers(&self, access: Access) -> bool {
        access != Access::Anywhere || self.has_connect() || self.current() == Some(access)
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
        bind: Option<SocketAddr>,
    },
    /// Opens or closes the invite row. Opening it, above the line saying what
    /// invited devices can do, is the confirmation the runtime requires for a
    /// code. With access off it turns on Anywhere first, or Nearby at `bind`
    /// where Anywhere is not set up.
    Invite {
        scope: ShareScope,
        bind: Option<SocketAddr>,
    },
    /// Another code in the open row, after one failed or ran out.
    NewCode {
        scope: ShareScope,
        bind: Option<SocketAddr>,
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
    connection: Option<(u64, EpochId)>,
    pending: Option<Operation>,
    reload: bool,
    reload_network: bool,
    /// A code was asked for and follows once access allows it.
    inviting: bool,
}

impl WorkspaceShare {
    pub(super) fn screen(&self) -> &ShareScreen {
        &self.screen
    }

    /// Whether the replies that arrive are for Share.
    pub(super) fn takes_requests(&self) -> bool {
        self.screen.open || self.pending.is_some()
    }

    pub(super) fn refresh(&mut self) {
        if self.screen.open && self.pending.is_none() {
            self.reload = true;
            self.reload_network = true;
        }
    }

    fn binding(&self) -> Option<(u64, &EpochId)> {
        self.connection.as_ref().map(|(link, epoch)| (*link, epoch))
    }

    pub(super) fn act(&mut self, client: Option<&mut ComputerLink>, intent: ShareIntent) {
        if matches!(&intent, ShareIntent::Toggle) {
            // Who can join still changes when Share closes right after.
            let changing = self
                .pending
                .take_if(|pending| matches!(pending, Operation::ChangeNetwork));
            if let Some(client) = client.filter(|_| changing.is_none()) {
                client.cancel_direct_access();
            }
            self.reset(!self.screen.open);
            self.screen.busy = changing.is_some();
            self.pending = changing;
            return;
        }

        let Some(client) = client else { return };
        let scope = match &intent {
            ShareIntent::Choose { scope, .. }
            | ShareIntent::ConfirmNarrowing { scope, .. }
            | ShareIntent::Invite { scope, .. }
            | ShareIntent::NewCode { scope, .. }
            | ShareIntent::AskRemove { scope, .. }
            | ShareIntent::ConfirmRemove { scope, .. } => scope,
            ShareIntent::Toggle => unreachable!("toggle handled above"),
        };
        if !self.screen.open
            || scope != &self.screen.scope
            || self.binding() != client.binding()
            || self.screen.busy
        {
            return;
        }
        match intent {
            ShareIntent::Choose { access, bind, .. } => self.choose(client, access, bind),
            ShareIntent::ConfirmNarrowing {
                confirmed, bind, ..
            } => {
                if let Some(access) = self.screen.narrowing.take().filter(|_| confirmed) {
                    self.set_access(client, access, bind);
                }
            }
            ShareIntent::Invite { bind, .. } if !self.screen.invite => {
                self.screen.invite = true;
                self.start_invite(client, bind);
            }
            ShareIntent::Invite { .. } => {
                self.screen.invite = false;
                self.screen.error = None;
                self.inviting = false;
                if let Some(shown) = self.screen.code.take()
                    && let Some(access) = &self.screen.access
                    && access.pending_invitation_id == Some(shown.id)
                {
                    let command = DirectAccessCommand::Cancel(rpc::DirectCancelInvitationRequest {
                        epoch: access.epoch.clone(),
                        id: shown.id,
                    });
                    self.queue(client, command, Operation::Cancel);
                }
            }
            ShareIntent::NewCode { bind, .. } => {
                if self.screen.invite && !self.inviting {
                    self.screen.code = None;
                    self.start_invite(client, bind);
                }
            }
            ShareIntent::AskRemove { key, .. } => {
                if self
                    .screen
                    .access
                    .as_ref()
                    .is_some_and(|access| access.can_manage && lists(access, &key))
                {
                    self.screen.removing = Some(key);
                }
            }
            ShareIntent::ConfirmRemove { key, confirmed, .. } => {
                if self.screen.removing.as_ref() != Some(&key) {
                    return;
                }
                self.screen.removing = None;
                let Some(access) = self
                    .screen
                    .access
                    .as_ref()
                    .filter(|access| confirmed && access.can_manage && lists(access, &key))
                else {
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
    fn choose(&mut self, client: &mut ComputerLink, access: Access, bind: Option<SocketAddr>) {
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
        if (access as u8) < current as u8 {
            self.screen.narrowing = Some(access);
        } else {
            self.set_access(client, access, bind);
        }
    }

    fn set_access(&mut self, client: &mut ComputerLink, access: Access, bind: Option<SocketAddr>) {
        match access {
            Access::Anywhere => self.set_network(client, rpc::DirectNetworkMode::Connect),
            Access::HostOnly => self.set_network(client, rpc::DirectNetworkMode::Off),
            Access::Nearby => match bind {
                Some(bind) => self.set_network(client, rpc::DirectNetworkMode::Direct { bind }),
                None => {
                    self.screen.error = Some(SameNetworkProblem::NoPrivateAddress.message().into())
                }
            },
        }
    }

    fn set_network(&mut self, client: &mut ComputerLink, mode: rpc::DirectNetworkMode) {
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

    /// Asks for a code, turning on access first (legacy).
    fn start_invite(&mut self, client: &mut ComputerLink, bind: Option<SocketAddr>) {
        self.screen.error = None;
        self.inviting = true;
        if self.screen.current() != Some(Access::HostOnly) {
            self.advance_invite(client);
            return;
        }
        match bind {
            _ if self.screen.has_connect() => {
                self.set_network(client, rpc::DirectNetworkMode::Connect)
            }
            Some(bind) => self.set_network(client, rpc::DirectNetworkMode::Direct { bind }),
            None => self.fail_invite(SameNetworkProblem::NoPrivateAddress.message()),
        }
    }

    /// The next step toward the code that was asked for: end a code
    /// still pending, then ask for a new one.
    fn advance_invite(&mut self, client: &mut ComputerLink) {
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
        client: &mut ComputerLink,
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

    pub(super) fn reconcile(&mut self, mut client: Option<&mut ComputerLink>) {
        let current = client.as_deref().and_then(ComputerLink::binding);
        let connected = current.is_some();
        if current != self.binding() {
            self.connection = current.map(|(link, epoch)| (link, epoch.clone()));
            if let Some(client) = client.as_deref_mut() {
                client.cancel_direct_access();
            }
            self.reset(self.screen.open);
        }
        let Some(client) = client.filter(|_| connected) else {
            return;
        };

        if self.takes_requests()
            && let Some(result) = client.take_direct_access_reply()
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
                        self.screen.invite = self.inviting;
                    }
                    self.screen.network = Some(Arc::new(snapshot));
                }
                (Operation::ChangeNetwork, Ok(DirectAccessResponse::Network(snapshot))) => {
                    self.screen.network = Some(Arc::new(snapshot));
                    self.screen.access = None;
                    self.screen.removing = None;
                    self.screen.code = None;
                    self.screen.invite = self.inviting;
                    self.reload_network = false;
                }
                (Operation::Inspect, Ok(DirectAccessResponse::Snapshot(snapshot))) => {
                    if self.screen.removing.as_ref().is_some_and(|key| {
                        let snapshot = &snapshot;
                        !snapshot.can_manage || !lists(snapshot, key)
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
        // A fresh code takes over when the shown one runs out.
        if !self.inviting
            && self.screen.error.is_none()
            && self.screen.code.as_ref().is_some_and(ShownCode::expired)
        {
            self.screen.code = None;
            self.inviting = true;
        }
        self.advance_invite(client);
    }
}

fn lists(access: &rpc::DirectAccessSnapshot, key: &str) -> bool {
    access.devices.iter().any(|device| device.device_key == key)
}

/// This machine's address on its local network with a free port, for the
/// Direct listener of Nearby only; a development run may name one instead.
fn same_network_bind() -> Option<SocketAddr> {
    if let Some(bind) = super::settings::same_network_bind() {
        return Some(bind);
    }
    cate_transport::same_network_bind()
}

/// What the dialog keeps for itself: the row the keyboard is on, the code's
/// countdown and picture, and what was copied when.
pub(super) struct ShareLocal {
    scope: ShareScope,
    /// Over the access choices and the code's row below them.
    nav: ListNav,
    ticker: Option<Task<()>>,
    qr: Option<(NonZeroU64, Option<Arc<QrCode>>)>,
    copied: Option<Instant>,
}

/// The rows of the list, in order: the access choices, then the code.
const CODE_ROW: usize = Access::ALL.len();

type Send = Arc<dyn Fn(&mut WorkspacesView, ShareIntent, &mut Context<WorkspacesView>)>;

fn sender() -> Send {
    Arc::new(|view, intent, cx| {
        view.request(
            Request::Computer(ComputerIntent::Share { key: None, intent }),
            cx,
        )
    })
}

/// Which rows of the list can be picked now.
fn enabled(screen: &ShareScreen) -> [bool; CODE_ROW + 1] {
    let can_change = screen
        .network
        .as_ref()
        .is_some_and(|network| network.can_change);
    let idle = !screen.busy && screen.narrowing.is_none() && screen.removing.is_none();
    let can_invite = match screen.current() {
        Some(Access::HostOnly) => can_change,
        Some(_) => screen
            .access
            .as_ref()
            .is_some_and(|access| access.can_manage && access.bound.is_some()),
        None => false,
    };
    let mut rows = [can_change && idle; CODE_ROW + 1];
    for (row, (access, ..)) in rows.iter_mut().zip(Access::ALL) {
        *row &= screen.offers(access);
    }
    rows[CODE_ROW] = (can_invite || screen.invite) && idle;
    rows
}

/// The keys the dialog shows at its foot.
pub(super) fn hints(screen: &ShareScreen) -> (usize, bool) {
    let rows = enabled(screen).iter().filter(|on| **on).count();
    (rows, true)
}

/// What a row does.
fn pick(
    view: &mut WorkspacesView,
    screen: &ShareScreen,
    index: usize,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) {
    let scope = screen.scope.clone();
    if index == CODE_ROW {
        let off = !screen.invite && screen.current() == Some(Access::HostOnly);
        let bind = off.then(same_network_bind).flatten();
        sender()(view, ShareIntent::Invite { scope, bind }, cx);
    } else {
        choose(view, screen, Access::ALL[index].0, window, cx);
    }
}

/// Wider access at once; narrower access asks first.
fn choose(
    view: &mut WorkspacesView,
    screen: &ShareScreen,
    access: Access,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) {
    let narrower = screen
        .current()
        .is_some_and(|current| (access as u8) < current as u8);
    let bind = (access == Access::Nearby).then(same_network_bind).flatten();
    let scope = screen.scope.clone();
    let intent = ShareIntent::Choose {
        scope: scope.clone(),
        access,
        bind,
    };
    sender()(view, intent, cx);
    if !narrower {
        return;
    }
    let question = if access == Access::HostOnly {
        LEAVES_ALL
    } else {
        LEAVES_DISTANT
    };
    ask(
        question,
        "Continue",
        window,
        cx,
        move |view, confirmed, cx| {
            let bind = (confirmed && access == Access::Nearby)
                .then(same_network_bind)
                .flatten();
            let intent = ShareIntent::ConfirmNarrowing {
                scope,
                confirmed,
                bind,
            };
            sender()(view, intent, cx);
        },
    );
}

/// A yes or no question over the dialog.
fn ask(
    question: &str,
    yes: &'static str,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
    answered: impl FnOnce(&mut WorkspacesView, bool, &mut Context<WorkspacesView>) + 'static,
) {
    let answer = window.prompt(PromptLevel::Warning, question, None, &[yes, "Cancel"], cx);
    cx.spawn(async move |view, cx| {
        let confirmed = answer.await == Ok(0);
        let _ = view.update(cx, |view, cx| answered(view, confirmed, cx));
    })
    .detach();
}

/// The keys of the list: arrows, Home and End, Enter and the digits.
pub(super) fn key(
    view: &mut WorkspacesView,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) {
    let Some(screen) = view
        .snapshot
        .computer
        .as_ref()
        .map(|computer| computer.share.clone())
    else {
        return;
    };
    let Some(local) = &mut view.share_local else {
        return;
    };
    match local.nav.key(&event.keystroke, &enabled(&screen)) {
        Some(ListKey::Pick(index)) => pick(view, &screen, index, window, cx),
        Some(ListKey::Moved) => cx.notify(),
        Some(ListKey::Into(_) | ListKey::Back) | None => return,
    }
    cx.stop_propagation();
}

pub(super) fn render(
    local: &mut Option<ShareLocal>,
    screen: &ShareScreen,
    here: &Here,
    scale: f32,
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
            nav: ListNav::default(),
            ticker: None,
            qr: None,
            copied: None,
        });
    }
    let state = local.as_mut().expect("Share state initialized");
    // The keyboard starts on who can connect now.
    if state.nav.active.is_none() {
        state.nav.active = screen
            .current()
            .and_then(|current| Access::ALL.iter().position(|(one, ..)| *one == current));
    }
    match &screen.code {
        None => {
            state.ticker = None;
            state.qr = None;
            state.copied = None;
        }
        Some(shown) => {
            if state.qr.as_ref().is_none_or(|(id, _)| *id != shown.id) {
                let qr = QrCode::encode_text(&shown.link(), QrCodeEcc::Medium);
                state.qr = Some((shown.id, qr.ok().map(Arc::new)));
                state.copied = None;
            }
            if shown.expired() {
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
        }
    }
    let active = state.nav.active;
    // The picture holds the link, for a phone.
    let qr = state
        .qr
        .as_ref()
        .filter(|_| screen.has_connect())
        .and_then(|(_, qr)| qr.clone());
    let copied = state
        .copied
        .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
    let send = sender();
    let theme = cx.cate().app.clone();
    let current = screen.current();
    let rows = enabled(screen);
    let digit = |index| design::digit_of(index, &rows);
    let warning = |id: &'static str, words: &'static str| {
        div()
            .id(id)
            .role(Role::Alert)
            .aria_label(words)
            .px_2()
            .py_1()
            .text_size(ui_px(TEXT_XS))
            .text_color(cx.theme().warning)
    };
    let connect_problem = screen
        .network
        .as_ref()
        .filter(|_| current == Some(Access::Anywhere))
        .and_then(|network| network.connect.problem())
        .map(|problem| warning("share-connect-problem", problem).child(problem));
    let nearby_problem = screen
        .code
        .as_ref()
        .and_then(|code| code.problem)
        .filter(|_| current == Some(Access::Nearby))
        .map(|problem| {
            warning("share-same-network-problem", problem.message())
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(div().min_w_0().child(problem.message()))
                .when(screen.has_connect(), |line| {
                    line.child(own_keys(use_anywhere(screen, &send, cx)))
                })
        });
    let mut access = div()
        .id("share-access")
        .role(Role::Group)
        .aria_label("Who can connect")
        .flex()
        .flex_col()
        .gap_px();
    for (index, (one, label, detail)) in Access::ALL.into_iter().enumerate() {
        if !screen.offers(one) {
            continue;
        }
        let on = current == Some(one);
        let row = row(label, label, detail, active == Some(index), cx)
            .selected(on)
            .disabled(!rows[index])
            .when(on, |row| {
                row.child(div().flex_none().child(design::icon(Glyph::Check)))
            })
            .children(digit(index).map(|digit| design::kbd(digit.to_string(), cx)));
        access = access.child(hovered(index, cx).child(bind_button_action(
            row,
            cx,
            move |view, window, cx| pick_shown(view, index, window, cx),
        )));
    }
    let invite = row(
        "share-invite-row",
        "Pair a device",
        "",
        active == Some(CODE_ROW),
        cx,
    )
    .disabled(!rows[CODE_ROW])
    .children(digit(CODE_ROW).map(|digit| design::kbd(digit.to_string(), cx)));
    Some(
        div()
            .id("workspace-share-panel")
            .w_full()
            .flex()
            .flex_col()
            .gap_px()
            .child(section("Who can connect", cx))
            .child(access)
            .children(connect_problem)
            .children(nearby_problem)
            .child(section("Devices", cx))
            .child(
                hovered(CODE_ROW, cx)
                    .id("share-invite")
                    .aria_expanded(screen.invite)
                    .child(bind_button_action(invite, cx, |view, window, cx| {
                        pick_shown(view, CODE_ROW, window, cx)
                    })),
            )
            .when(screen.invite, |panel| {
                panel.child(pairing_code(screen, qr, scale, copied, &send, cx))
            })
            .children(
                screen
                    .error
                    .clone()
                    .filter(|_| !screen.invite)
                    .map(|error| error_line(error, cx)),
            )
            .child(
                div()
                    .px_2p5()
                    .py_1()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(format!(
                        "A connected device can open every workspace on {} computer and use it as you.",
                        if here.this_computer { "this" } else { "that" }
                    )),
            )
            .child(devices(screen, here, cx))
            .into_any_element(),
    )
}

/// A click or press on a row, on what is shown then.
fn pick_shown(
    view: &mut WorkspacesView,
    index: usize,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) {
    if let Some(computer) = &view.snapshot.computer {
        let screen = computer.share.clone();
        pick(view, &screen, index, window, cx);
    }
}

/// The pointer moves the keyboard's row.
fn hovered(index: usize, cx: &Context<WorkspacesView>) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(("share-row", index))
        .on_mouse_move(cx.listener(move |view, _, _, cx| {
            if let Some(local) = &mut view.share_local
                && local.nav.active != Some(index)
            {
                local.nav.active = Some(index);
                cx.notify();
            }
        }))
}

/// A control beside the list keeps its own keys.
fn own_keys(control: impl IntoElement) -> gpui_kit::Div {
    div()
        .flex_none()
        .on_key_down(|event, _, cx| {
            if event.keystroke.key != "escape" {
                cx.stop_propagation();
            }
        })
        .child(control)
}

/// A group's heading (Electron `ListSection`).
fn section(label: &'static str, cx: &Context<WorkspacesView>) -> AnyElement {
    div()
        .px_2p5()
        .pt_3()
        .pb_1()
        .text_size(ui_px(TEXT_XS))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(cx.cate().app.text_muted)
        .child(label)
        .into_any_element()
}

/// A row of the list (Electron `ListRow`): its label, what picking it does,
/// and at its end what the caller adds.
fn row(
    id: &'static str,
    label: &'static str,
    detail: &'static str,
    active: bool,
    cx: &Context<WorkspacesView>,
) -> Button {
    let theme = cx.cate().app.clone();
    Button::new(id)
        .ghost()
        .tab_stop(false)
        .accessibility_label(label)
        .justify_start()
        .w_full()
        .min_h(ui_px(32.0))
        .flex()
        .items_center()
        .gap_2p5()
        .px_2p5()
        .rounded(px(design::metrics::RADIUS))
        .text_size(ui_px(TEXT_MD))
        .text_color(theme.text_primary)
        .when(active, |row| row.bg(theme.text_primary.opacity(0.07)))
        // A Button sizes its own content smaller than the dialog's rows.
        .child(div().flex_none().text_size(ui_px(TEXT_MD)).child(label))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .child(detail),
        )
        .child(div().flex_1())
}

fn use_anywhere(screen: &ShareScreen, send: &Send, cx: &Context<WorkspacesView>) -> AnyElement {
    let send = send.clone();
    let scope = screen.scope.clone();
    let can_change = screen
        .network
        .as_ref()
        .is_some_and(|network| network.can_change);
    let button = design::primary_button("share-use-anywhere", "Use Anywhere")
        .small()
        .disabled(!can_change || screen.busy || screen.narrowing.is_some());
    bind_button_action(button, cx, move |view, _, cx| {
        let intent = ShareIntent::Choose {
            scope: scope.clone(),
            access: Access::Anywhere,
            bind: None,
        };
        send(view, intent, cx)
    })
    .into_any_element()
}

/// The one-time code under the invite row (legacy `PairingCode`).
fn pairing_code(
    screen: &ShareScreen,
    qr: Option<Arc<QrCode>>,
    scale: f32,
    copied: bool,
    send: &Send,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let shown = screen.code.as_ref();
    let expired = shown.is_some_and(ShownCode::expired);
    let copy = |shown: &ShownCode| {
        let text = Zeroizing::new(shown.code.as_str().to_owned());
        let label = if copied {
            "Copied"
        } else {
            "Copy pairing code"
        };
        let glyph = if copied { Glyph::Check } else { Glyph::Files };
        bind_button_action(
            design::Tone::Muted
                .of(design::icon_button("share-copy-code", glyph, label), cx)
                .xsmall()
                .disabled(expired),
            cx,
            move |view, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.as_str().to_owned()));
                if let Some(local) = &mut view.share_local {
                    local.copied = Some(Instant::now());
                }
                cx.notify();
            },
        )
    };
    let again = (expired || (shown.is_none() && screen.error.is_some())).then(|| {
        let send = send.clone();
        let scope = screen.scope.clone();
        let off = screen.current() == Some(Access::HostOnly);
        bind_button_action(
            Button::new("share-new-code")
                .link()
                .label("New code")
                .small()
                .disabled(screen.busy),
            cx,
            move |view, _, cx| {
                let bind = off.then(same_network_bind).flatten();
                let scope = scope.clone();
                send(view, ShareIntent::NewCode { scope, bind }, cx)
            },
        )
    });
    div()
        .id("share-code")
        .role(Role::Group)
        .aria_label("Pairing code")
        .mb_1()
        .px_2()
        .py_1p5()
        .flex()
        .gap_3()
        .children(qr.map(|qr| qr_picture(qr, scale).when(expired, |qr| qr.opacity(0.2))))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .gap_1p5()
                .map(|column| match again {
                    Some(again) => column.child(div().flex().child(own_keys(again))),
                    None => {
                        let hint = match shown {
                            None => "Creating a code…",
                            Some(_) if screen.has_connect() => {
                                "Scan with your iPhone camera, or type the code in Connect to a Computer on another computer"
                            }
                            Some(_) => "Type the code in Connect to a Computer on another computer",
                        };
                        column.child(
                            div()
                                .id("share-code-hint")
                                .role(Role::Label)
                                .aria_label(hint)
                                .text_size(ui_px(TEXT_XS))
                                .text_color(theme.text_secondary)
                                .child(hint),
                        )
                    }
                })
                .children(shown.map(|shown| {
                    let code = shown.code.as_str().to_owned();
                    div()
                        .flex()
                        .items_start()
                        .gap_1()
                        .child(
                            div()
                                .id("share-code-text")
                                .role(Role::Label)
                                .aria_label(code.clone())
                                .min_w_0()
                                .flex_1()
                                .font_family("monospace")
                                .text_size(ui_px(TEXT_XS))
                                .text_color(if expired {
                                    theme.text_muted
                                } else {
                                    theme.text_primary
                                })
                                .when(expired, |code| code.line_through())
                                .child(code),
                        )
                        .child(own_keys(copy(shown)))
                }))
                .children(screen.error.clone().map(|error| error_line(error, cx))),
        )
        .into_any_element()
}

/// How high and wide the picture of a code is: Electron's 76 points, more
/// where a longer code needs whole device pixels for its modules.
fn qr_side(modules: i32, scale: f32) -> f32 {
    let pixels = (1.25 * scale).ceil().max(2.0);
    ((modules + 2 * QR_MARGIN) as f32 * pixels / scale).max(76.0)
}

const QR_MARGIN: i32 = 2;

/// The link as a QR, drawn here. Black on white in every theme, so cameras
/// read it.
fn qr_picture(qr: Arc<QrCode>, scale: f32) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id("share-qr")
        .role(Role::Image)
        .aria_label("Pairing QR code")
        .size(ui_px(qr_side(qr.size(), scale)))
        .flex_none()
        .rounded(ui_px(5.0))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    window.paint_quad(fill(bounds, white()));
                    let modules = qr.size();
                    // Whole device pixels keep every module the same size.
                    let scale = window.scale_factor();
                    let room = bounds.size.width.min(bounds.size.height).as_f32() * scale;
                    let module = (room / (modules + 2 * QR_MARGIN) as f32).floor().max(1.0) / scale;
                    let inset = (room / scale - module * modules as f32) / 2.0;
                    let inset = (inset * scale).round() / scale;
                    for y in 0..modules {
                        let mut x = 0;
                        while x < modules {
                            let start = x;
                            while x < modules && qr.get_module(x, y) {
                                x += 1;
                            }
                            if x > start {
                                let at = |cells: i32| px(inset + module * cells as f32);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        bounds.origin + point(at(start), at(y)),
                                        size(px(module * (x - start) as f32), px(module)),
                                    ),
                                    black(),
                                ));
                            }
                            x += 1;
                        }
                    }
                },
            )
            .size_full(),
        )
}

fn error_line(error: String, cx: &Context<WorkspacesView>) -> AnyElement {
    div()
        .id("share-error")
        .role(Role::Alert)
        .px_2()
        .text_size(ui_px(TEXT_XS))
        .text_color(cx.theme().danger)
        .child(error)
        .into_any_element()
}

/// Legacy `relativeTime`.
fn relative_time(then_ms: u64, now_ms: u64) -> String {
    let ago =
        |count: u64, unit: &str| format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" });
    let rounded = |value: u64, by: u64| (value + by / 2) / by;
    let seconds = rounded(now_ms.saturating_sub(then_ms), 1000);
    let minutes = rounded(seconds, 60);
    let hours = rounded(minutes, 60);
    match (seconds, minutes, hours) {
        (..60, _, _) => "just now".into(),
        (_, ..60, _) => ago(minutes, "minute"),
        (_, _, ..24) => ago(hours, "hour"),
        _ => ago(rounded(hours, 24), "day"),
    }
}

/// Legacy `WorkspaceDevices`: every device that has opened the workspace,
/// paired or as a user of its machine, each removable.
fn devices(screen: &ShareScreen, here: &Here, cx: &Context<WorkspacesView>) -> AnyElement {
    let send = sender();
    let theme = cx.cate().app.clone();
    let access = screen.access.as_deref();
    let listed = access.map_or(&[][..], |access| &access.devices);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    let mut list = div()
        .id("share-devices")
        .role(Role::List)
        .aria_label("Devices")
        .flex()
        .flex_col()
        .gap_px();
    for (index, device) in listed.iter().enumerate() {
        let id = parse_direct_device_key(&device.device_key)
            .map(|key| device_id(&key))
            .unwrap_or_default();
        let own = here.own == id;
        let here = own || here.others.contains(&id);
        let name = if device.name.is_empty() {
            "New device"
        } else {
            &device.name
        };
        let how = if device.paired {
            "Paired"
        } else {
            "Connected as this computer's user"
        };
        let tooltip = format!("{how} · fingerprint {}", &id[..id.len().min(16)]);
        let seen = if here {
            "here now".into()
        } else {
            device
                .last_seen_ms
                .map(|seen| relative_time(seen, now))
                .unwrap_or_default()
        };
        let mut row =
            div()
                .id(("share-device", index))
                .group(format!("share-device-{index}"))
                .role(Role::ListItem)
                .tip(tooltip)
                .min_h(ui_px(28.0))
                .flex()
                .items_center()
                .gap_2p5()
                .px_2()
                .py_0p5()
                .rounded(ui_px(6.0))
                .hover(|row| row.bg(theme.text_primary.opacity(0.07)))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_wrap()
                        .gap_x_1()
                        .text_size(ui_px(TEXT_MD))
                        .text_color(theme.text_primary)
                        .child(name.to_owned())
                        .child(div().text_color(theme.text_muted).child(
                            match (own, device.paired) {
                                (true, true) => "(this device)",
                                (true, false) => "(this device) · as this computer's user",
                                (false, true) => "",
                                (false, false) => "· as this computer's user",
                            },
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(seen),
                );
        if access.is_some_and(|access| access.can_manage) {
            let send = send.clone();
            let scope = screen.scope.clone();
            let key = device.device_key.clone();
            let (asked, paired) = (name.to_owned(), device.paired);
            row = row.child(own_keys(
                div()
                    .opacity(0.0)
                    .group_hover(format!("share-device-{index}"), |remove| {
                        remove.opacity(1.0)
                    })
                    .child(bind_button_action(
                        design::Tone::Danger
                            .of(
                                design::icon_button(
                                    ("share-remove-device", index),
                                    Glyph::Trash2,
                                    format!("Remove {name}"),
                                ),
                                cx,
                            )
                            .xsmall()
                            .disabled(screen.busy || screen.removing.is_some()),
                        cx,
                        move |view, window, cx| {
                            let (scope, key) = (scope.clone(), key.clone());
                            let ask_of = ShareIntent::AskRemove {
                                scope: scope.clone(),
                                key: key.clone(),
                            };
                            send(view, ask_of, cx);
                            let consequence = if paired {
                                "It can no longer connect until it pairs again with a new code."
                            } else {
                                "It is disconnected, and comes back when it connects again as a user of the computer."
                            };
                            let question = format!("Remove \"{asked}\"? {consequence}");
                            let send = send.clone();
                            ask(&question, "Remove", window, cx, move |view, confirmed, cx| {
                                let intent = ShareIntent::ConfirmRemove {
                                    scope,
                                    key,
                                    confirmed,
                                };
                                send(view, intent, cx);
                            });
                        },
                    )),
            ));
        }
        list = list.child(row);
    }
    div()
        .flex()
        .flex_col()
        .when(access.is_some() && listed.is_empty(), |section| {
            section.child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("No device has connected yet."),
            )
        })
        .child(list)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::pairing::{DirectInvitation, pairing_link_code};

    #[test]
    fn last_seen_reads_like_the_legacy_relative_time() {
        const MINUTE: u64 = 60_000;
        for (ago, text) in [
            (0, "just now"),
            (59_000, "just now"),
            (MINUTE, "1 minute ago"),
            (45 * MINUTE, "45 minutes ago"),
            (60 * MINUTE, "1 hour ago"),
            (2 * 60 * MINUTE, "2 hours ago"),
            (24 * 60 * MINUTE, "1 day ago"),
            (72 * 60 * MINUTE, "3 days ago"),
        ] {
            assert_eq!(relative_time(1_000_000_000 - ago, 1_000_000_000), text);
        }
        // A runtime whose clock is ahead.
        assert_eq!(relative_time(2_000, 1_000), "just now");
    }

    #[test]
    fn the_qr_holds_the_link_that_opens_the_invitation() {
        let mut runtime_key = [7; 44];
        runtime_key[..12].copy_from_slice(&[
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 3, 33, 0,
        ]);
        let invitation = DirectInvitation {
            workspace: [1; 32],
            runtime_key,
            endpoint: "192.168.1.20:40001".parse().unwrap(),
            direct: "192.168.1.20:40002".parse().unwrap(),
            secret: [9; 32],
        };
        let shown = ShownCode {
            id: NonZeroU64::MIN,
            code: Arc::new(invitation.to_code().unwrap()),
            issued: Instant::now(),
            problem: None,
        };
        let link = shown.link();
        assert_eq!(pairing_link_code(&link), Some(shown.code.as_str()));
        let read = DirectInvitation::from_code(&link).unwrap();
        assert_eq!(read.secret, invitation.secret);
        assert_eq!(read.direct, invitation.direct);
        // Small on a sharp screen, and whole pixels a module on every one.
        let qr = QrCode::encode_text(&link, QrCodeEcc::Medium).unwrap();
        assert!(qr_side(qr.size(), 2.0) <= 96.0, "{}", qr.size());
        assert!(qr_side(qr.size(), 1.0) <= 132.0, "{}", qr.size());
    }
}
