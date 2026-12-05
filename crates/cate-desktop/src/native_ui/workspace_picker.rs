//! The workspace picker (legacy `WorkspacePicker`): recent workspaces, then
//! opening a folder, another computer and joining a shared workspace. The
//! Welcome page shows it on its card; over a workspace the sidebar's plus
//! button (Open Workspace…, Command-O) toggles it as a popover below the
//! button, and an outside click dismisses it.

use super::{
    WorkspacesView, bind_button_action,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{ROW_HEIGHT, TEXT_XS},
        ui_px,
    },
    worker::{Request, SavedWorkspaceAction, Screen},
};
use cate_desktop::DesktopWorkspace;
use gpui_kit::{
    AnyElement, Bounds, Context, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels,
    Role, SharedString, Styled, anchored,
    base::Disableable,
    canvas,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    deferred, div,
    prelude::*,
    px,
};
use std::{cell::Cell, rc::Rc};

/// Where the sidebar's plus button was painted: a press on it toggles the
/// popover rather than counting as an outside click.
pub(super) type TriggerBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

const POPOVER_WIDTH: f32 = 360.0;

/// The ways in a picker row runs.
#[derive(Clone)]
enum Pick {
    Workspace(DesktopWorkspace),
    Folder,
    Remote,
    Join,
}

impl WorkspacesView {
    /// The picker's rows under the legacy section headings.
    pub(super) fn workspace_picker(&self, cx: &Context<Self>) -> AnyElement {
        let history = &self.snapshot.history;
        let mut recent: Vec<&DesktopWorkspace> = history.recent.iter().collect();
        recent.extend(
            history
                .listed
                .iter()
                .filter(|workspace| !history.recent.contains(workspace)),
        );
        let row = |id: SharedString, glyph: Glyph, label: String, detail: Option<&str>| {
            Button::new(id)
                .ghost()
                .small()
                .w_full()
                .h(ui_px(ROW_HEIGHT + 4.0))
                .icon(design::icon(glyph))
                .label(label)
                .children(detail.map(|detail| {
                    div()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(cx.cate().app.text_muted)
                        .child(detail.to_owned())
                }))
                .child(div().flex_1())
        };
        let pick = |button: Button, pick: Pick| {
            bind_button_action(button, cx, move |view, _, cx| {
                view.run_pick(pick.clone(), cx)
            })
        };
        let section = |title: &'static str| design::section_label(title, cx).pt_2();
        div()
            .id("workspace-picker")
            .role(Role::List)
            .aria_label("Open a workspace")
            .w_full()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(!recent.is_empty(), |list| {
                list.child(section("Recent workspaces")).children(
                    recent.into_iter().enumerate().map(|(index, workspace)| {
                        let name = history.name(workspace);
                        let forget = (!history.listed.contains(workspace)).then(|| {
                            let workspace = workspace.clone();
                            bind_button_action(
                                design::icon_button(
                                    ("forget-recent-workspace", index),
                                    Glyph::Close,
                                    format!("Remove {name}"),
                                )
                                .xsmall(),
                                cx,
                                move |view, _, cx| {
                                    view.request(
                                        Request::SavedWorkspace(
                                            workspace.clone(),
                                            SavedWorkspaceAction::Forget,
                                        ),
                                        cx,
                                    )
                                },
                            )
                        });
                        let detail = match workspace {
                            DesktopWorkspace::Local(_) => None,
                            _ => Some("Remote computer"),
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().min_w_0().child(pick(
                                row(
                                    format!("recent-workspace-{index}").into(),
                                    Glyph::Folder,
                                    name,
                                    detail,
                                ),
                                Pick::Workspace(workspace.clone()),
                            )))
                            .children(forget)
                    }),
                )
            })
            .child(section("Open"))
            .child(pick(
                row(
                    "open-folder".into(),
                    Glyph::Folder,
                    "Open Folder…".into(),
                    Some("This device"),
                )
                .disabled(self.picker_open),
                Pick::Folder,
            ))
            .child(section("Other computers"))
            .child(pick(
                row(
                    "add-ssh-machine".into(),
                    Glyph::Plus,
                    "Add an SSH machine…".into(),
                    None,
                ),
                Pick::Remote,
            ))
            .child(section("Shared with you"))
            .child(pick(
                row(
                    "show-join-workspace".into(),
                    Glyph::Globe,
                    "Join Workspace…".into(),
                    None,
                ),
                Pick::Join,
            ))
            .into_any_element()
    }

    /// The popover over a workspace, anchored below the sidebar's plus
    /// button; `None` while it is closed.
    pub(super) fn workspace_picker_popover(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.workspace_picker_open {
            return None;
        }
        let theme = cx.cate().app.clone();
        let trigger = self.workspace_picker_trigger.clone();
        Some(
            deferred(
                anchored().snap_to_window_with_margin(px(8.0)).child(
                    div()
                        .id("workspace-picker-popover")
                        .role(Role::Dialog)
                        .aria_label("Open a workspace")
                        .mt_1()
                        .w(ui_px(POPOVER_WIDTH))
                        .max_h(ui_px(480.0))
                        .overflow_y_scroll()
                        .occlude()
                        .p_2()
                        .rounded(ui_px(8.0))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.surface[1])
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down_out(cx.listener(
                            move |view, event: &MouseDownEvent, _, cx| {
                                if trigger
                                    .get()
                                    .is_some_and(|bounds| bounds.contains(&event.position))
                                {
                                    return;
                                }
                                view.workspace_picker_open = false;
                                cx.notify();
                            },
                        ))
                        .child(self.workspace_picker(cx)),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// An invisible element over the plus button that records its bounds.
    pub(super) fn track_workspace_picker_trigger(&self) -> impl IntoElement + use<> {
        let trigger = self.workspace_picker_trigger.clone();
        canvas(
            move |bounds, _, _| trigger.set(Some(bounds)),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    fn run_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        let current = match &self.snapshot.screen {
            Screen::Workspace { folder, .. } => Some(folder.clone()),
            _ => None,
        };
        self.workspace_picker_open = false;
        match (pick, current) {
            (Pick::Folder, _) => self.choose_folder(cx),
            (Pick::Workspace(workspace), Some(current)) if workspace == current => cx.notify(),
            (Pick::Workspace(workspace), Some(_)) => self.switch_workspace(workspace, cx),
            (Pick::Workspace(workspace), None) => self.request(
                Request::SavedWorkspace(workspace, SavedWorkspaceAction::Open),
                cx,
            ),
            // Another computer and joining take the window from the
            // workspace (legacy keeps them in the picker).
            (Pick::Remote, current) => {
                if current.is_some() {
                    self.request(Request::Back, cx);
                }
                self.request(Request::RemotePicker, cx)
            }
            (Pick::Join, current) => {
                if current.is_some() {
                    self.request(Request::Back, cx);
                }
                self.request(Request::ShowJoin, cx)
            }
        }
    }
}
