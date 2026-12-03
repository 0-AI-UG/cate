use super::{Request, WorkspacesView, bind_button_action};
use cate_client::{DocumentConnectionIssue, DocumentConnectionState, ReconnectState};
use cate_desktop::{DesktopWorkspace, DocumentTransportError, LocalReconnectSession};
use cate_model::EpochId;
use cate_protocol::{
    RpcErrorCode,
    terminal_rpc::{ScrollbackChange, ScrollbackSnapshot, valid_workspace_scrollback},
};
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, Role, Window,
    base::{Disableable, StyledExt},
    component::{
        ActiveTheme,
        button::Button,
        input::{Input, InputState},
    },
    div,
    prelude::*,
    px,
};

const CHANGED: &str =
    "Terminal settings changed. Review the current scrollback limit and try again.";
const SAVE_ERROR: &str = "The runtime did not confirm the scrollback change.";
const READ_ERROR: &str = "Could not read terminal settings. Refresh to try again.";

#[derive(Clone)]
pub(super) enum ScrollbackIntent {
    Toggle,
    Save(ScrollbackChange),
    Refresh,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ScrollbackScreen {
    pub(super) open: bool,
    epoch: Option<EpochId>,
    snapshot: Option<ScrollbackSnapshot>,
    notice: Option<&'static str>,
    input_version: u64,
}

#[cfg(test)]
impl ScrollbackScreen {
    pub(super) fn snapshot(&self) -> Option<&ScrollbackSnapshot> {
        self.snapshot.as_ref()
    }
}

#[derive(Default)]
pub(super) struct WorkspaceScrollback {
    screen: ScrollbackScreen,
}

impl WorkspaceScrollback {
    pub(super) fn screen(&self) -> &ScrollbackScreen {
        &self.screen
    }

    pub(super) fn observe_epoch(&mut self, epoch: Option<&EpochId>) {
        if self.screen.epoch.as_ref() != epoch {
            self.screen.epoch = epoch.cloned();
            self.screen.snapshot = None;
            self.screen.notice = None;
        }
    }

    pub(super) async fn act(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        intent: ScrollbackIntent,
    ) {
        self.observe_epoch(client.as_deref().and_then(admitted_epoch));
        match intent {
            ScrollbackIntent::Toggle => {
                self.screen.open = !self.screen.open;
                if !self.screen.open {
                    self.screen.snapshot = None;
                    self.screen.notice = None;
                    return;
                }
                if let Some(client) = client {
                    self.refresh(client, None).await;
                }
            }
            ScrollbackIntent::Refresh if self.screen.open => {
                if let Some(client) = client {
                    self.refresh(client, None).await;
                }
            }
            ScrollbackIntent::Save(change)
                if self.screen.open && valid_workspace_scrollback(change.lines) =>
            {
                if let Some(client) = client {
                    self.save(client, change).await;
                }
            }
            _ => {}
        }
    }

    async fn refresh(&mut self, client: &mut LocalReconnectSession, notice: Option<&'static str>) {
        self.screen.snapshot = None;
        self.screen.notice = notice;
        if self.screen.epoch.is_none() {
            return;
        }
        let result = client.terminal_scrollback().await;
        self.observe_epoch(admitted_epoch(client));
        if let Ok(snapshot) = result
            && self.accepts(&snapshot)
        {
            self.install(snapshot, notice);
        } else if self.screen.epoch.is_some() {
            self.screen.notice = Some(notice.unwrap_or(READ_ERROR));
        }
    }

    async fn save(&mut self, client: &mut LocalReconnectSession, change: ScrollbackChange) {
        let Some(snapshot) = self.screen.snapshot.as_ref().filter(|snapshot| {
            snapshot.epoch == change.epoch && snapshot.revision == change.expected_revision
        }) else {
            self.refresh(client, Some(CHANGED)).await;
            return;
        };
        if snapshot.lines == change.lines {
            return;
        }
        let result = client.set_terminal_scrollback(&change).await;
        self.observe_epoch(admitted_epoch(client));
        let notice = match result {
            Ok(snapshot)
                if self.accepts(&snapshot)
                    && snapshot.epoch == change.epoch
                    && Some(snapshot.revision) == change.expected_revision.checked_add(1)
                    && snapshot.lines == change.lines =>
            {
                self.install(snapshot, None);
                return;
            }
            Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)))
                if error.code == RpcErrorCode::Conflict =>
            {
                CHANGED
            }
            _ => SAVE_ERROR,
        };
        self.refresh(client, Some(notice)).await;
    }

    fn accepts(&self, snapshot: &ScrollbackSnapshot) -> bool {
        self.screen.epoch.as_ref() == Some(&snapshot.epoch)
            && valid_workspace_scrollback(snapshot.lines)
    }

    fn install(&mut self, snapshot: ScrollbackSnapshot, notice: Option<&'static str>) {
        self.screen.snapshot = Some(snapshot);
        self.screen.input_version = self.screen.input_version.saturating_add(1);
        self.screen.notice = notice;
    }
}

pub(super) fn admitted_epoch(client: &LocalReconnectSession) -> Option<&EpochId> {
    let core = client.session().core();
    if !matches!(client.state(), ReconnectState::Live { .. })
        || core.state() != DocumentConnectionState::Live
    {
        return None;
    }
    core.projection()
        .map(|projection| &projection.confirmed().epoch)
}

#[derive(Clone)]
pub(super) struct ScrollbackInput {
    state: Entity<InputState>,
    version: u64,
    snapshot: ScrollbackSnapshot,
}

impl ScrollbackInput {
    fn new(
        snapshot: &ScrollbackSnapshot,
        version: u64,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        let value = snapshot
            .lines
            .map_or_else(String::new, |lines| lines.to_string());
        let state = cx.new(|cx| InputState::new(window, cx).default_value(value));
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            version,
            snapshot: snapshot.clone(),
        }
    }

    fn change(&self, lines: Option<u16>) -> ScrollbackChange {
        ScrollbackChange {
            epoch: self.snapshot.epoch.clone(),
            expected_revision: self.snapshot.revision,
            lines,
        }
    }
}

fn entered_lines(value: &str) -> Option<u16> {
    let value = value.trim();
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let lines = value.parse::<u16>().ok()?;
    valid_workspace_scrollback(Some(lines)).then_some(lines)
}

fn control(
    id: &'static str,
    label: &'static str,
    disabled: bool,
    folder: &DesktopWorkspace,
    intent: ScrollbackIntent,
    cx: &Context<WorkspacesView>,
) -> Button {
    let folder = folder.clone();
    bind_button_action(
        Button::new(id).label(label).disabled(disabled),
        cx,
        move |view, _, cx| {
            if !disabled {
                send(view, &folder, intent.clone(), cx);
            }
        },
    )
}

fn send(
    view: &mut WorkspacesView,
    folder: &DesktopWorkspace,
    intent: ScrollbackIntent,
    cx: &mut Context<WorkspacesView>,
) {
    view.request(
        Request::Scrollback {
            folder: folder.clone(),
            intent,
        },
        cx,
    );
}

pub(super) fn render(
    screen: &ScrollbackScreen,
    folder: &DesktopWorkspace,
    input: &mut Option<ScrollbackInput>,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> Option<AnyElement> {
    if !screen.open {
        *input = None;
        return None;
    }
    let status = match &screen.snapshot {
        Some(snapshot) => match snapshot.lines {
            Some(lines) => format!("Workspace history limit: {lines} lines."),
            None => "Using each terminal’s launch default.".to_owned(),
        },
        None if screen.epoch.is_some() => "Refresh to read terminal settings.".to_owned(),
        None => "Waiting for the workspace connection…".to_owned(),
    };
    let form = screen.snapshot.as_ref().map(|snapshot| {
        if input.as_ref().is_none_or(|input| {
            input.version != screen.input_version || input.snapshot != *snapshot
        }) {
            *input = Some(ScrollbackInput::new(
                snapshot,
                screen.input_version,
                window,
                cx,
            ));
        }
        let input = input
            .as_ref()
            .expect("input for observed scrollback settings");
        scrollback_form(input, folder, cx)
    });
    if form.is_none() {
        *input = None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().font_semibold().child("Terminal scrollback"))
                    .child(control(
                        "refresh-workspace-scrollback",
                        "Refresh",
                        screen.epoch.is_none(),
                        folder,
                        ScrollbackIntent::Refresh,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("workspace-scrollback-status")
                    .role(Role::Label)
                    .aria_value(status.clone())
                    .text_sm()
                    .child(status),
            )
            .when_some(screen.notice, |panel, notice| {
                panel.child(div().text_sm().text_color(cx.theme().danger).child(notice))
            })
            .children(form)
            .into_any_element(),
    )
}

fn scrollback_form(
    input: &ScrollbackInput,
    folder: &DesktopWorkspace,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let value = input.state.read(cx).value();
    let lines = entered_lines(&value);
    let apply_disabled = lines.is_none() || lines == input.snapshot.lines;
    let apply = {
        let input = input.clone();
        let folder = folder.clone();
        bind_button_action(
            Button::new("apply-workspace-scrollback")
                .label("Apply Scrollback")
                .disabled(apply_disabled),
            cx,
            move |view, _, cx| {
                if let Some(lines) = entered_lines(&input.state.read(cx).value())
                    && Some(lines) != input.snapshot.lines
                {
                    send(
                        view,
                        &folder,
                        ScrollbackIntent::Save(input.change(Some(lines))),
                        cx,
                    );
                }
            },
        )
    };
    div()
        .flex()
        .flex_wrap()
        .items_end()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w(px(160.))
                .child(div().text_sm().child("Scrollback lines"))
                .child(
                    Input::new(&input.state)
                        .id("workspace-scrollback-lines")
                        .aria_label("Scrollback lines"),
                ),
        )
        .child(apply)
        .child(control(
            "reset-workspace-scrollback",
            "Use Launch Default",
            input.snapshot.lines.is_none(),
            folder,
            ScrollbackIntent::Save(input.change(None)),
            cx,
        ))
        .when(!value.trim().is_empty() && lines.is_none(), |row| {
            row.child(div().text_sm().child("Enter 100 to 10,000 lines."))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollback_input_accepts_only_whole_lines_in_workspace_bounds() {
        assert_eq!(entered_lines(" 100 "), Some(100));
        assert_eq!(entered_lines("10000"), Some(10_000));
        for invalid in ["", "0", "99", "10001", "100.5", "-100", "+100", "65536"] {
            assert_eq!(entered_lines(invalid), None, "accepted {invalid}");
        }
    }

    #[test]
    fn scrollback_observation_is_retired_on_disconnect_and_new_epoch() {
        let first = EpochId::new("scrollback-first").unwrap();
        let second = EpochId::new("scrollback-second").unwrap();
        let mut owner = WorkspaceScrollback::default();
        owner.screen.open = true;
        owner.observe_epoch(Some(&first));
        let snapshot = ScrollbackSnapshot {
            epoch: first.clone(),
            revision: 4,
            lines: Some(500),
        };
        assert!(owner.accepts(&snapshot));
        owner.install(snapshot.clone(), None);
        let initial_version = owner.screen().input_version;
        owner.install(snapshot.clone(), None);
        assert_ne!(owner.screen().input_version, initial_version);
        owner.observe_epoch(None);
        assert!(owner.screen().open);
        assert!(owner.screen().snapshot.is_none());
        owner.observe_epoch(Some(&second));
        assert!(!owner.accepts(&snapshot));
    }
}
