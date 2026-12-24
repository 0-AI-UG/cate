//! The workspace picker (legacy `WorkspacePicker`): recent workspaces, then
//! opening a folder, another computer and joining a shared workspace. The
//! Welcome page shows it on its card; over a workspace the sidebar's plus
//! button (Open Workspace…, Command-O) toggles it as a popover below the
//! button, and an outside click dismisses it. Adding an SSH machine and
//! joining take their codes in the picker's own rows (legacy
//! `InlinePickerInput`); a machine's folders open in the machine folder
//! dialog over the window.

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
use cate_transport::machine::SshTarget;
use gpui_kit::{
    AnyElement, Bounds, Context, Entity, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    Pixels, PromptLevel, Role, SharedString, Styled, Subscription, Window, anchored,
    base::Disableable,
    canvas,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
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
    Machine(SshTarget),
    AddMachine,
    Join,
}

/// Which inline field of the picker a form is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FormKind {
    Machine,
    Join,
}

/// An expanded picker row's field (legacy `InlinePickerInput`): the code,
/// and why the last submit did not take it.
pub(super) struct InlineForm {
    input: Entity<InputState>,
    error: Option<String>,
    /// The code went to the worker, so its Join failure shows here.
    submitted: bool,
    _enter: Subscription,
}

impl InlineForm {
    fn new(
        kind: FormKind,
        value: String,
        window: &mut Window,
        cx: &mut Context<WorkspacesView>,
    ) -> Self {
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx).default_value(value);
            match kind {
                FormKind::Machine => state.placeholder("ssh user@example.com -p 22"),
                FormKind::Join => state
                    .placeholder("Pairing code or link")
                    .masked(true)
                    .validate(|value, _| value.len() <= 256 && !value.contains(['\r', '\n', '\0'])),
            }
        });
        let enter = cx.subscribe(&input, move |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.submit_form(kind, cx);
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        Self {
            input,
            error: None,
            submitted: false,
            _enter: enter,
        }
    }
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
        let row = |id: SharedString, glyph: Glyph, label: String, detail: Option<SharedString>| {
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
                        .child(detail)
                }))
                .child(div().flex_1())
        };
        let pick = |button: Button, pick: Pick| {
            bind_button_action(button, cx, move |view, window, cx| {
                view.run_pick(pick.clone(), window, cx)
            })
        };
        let section = |title: &'static str| design::section_label(title, cx).pt_2();
        div()
            .id("workspace-picker")
            .track_focus(&self.picker_focus)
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
                        let detail = history.computer(workspace).map(Into::into);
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
                    Some("This device".into()),
                )
                .disabled(self.picker_open),
                Pick::Folder,
            ))
            .child(section("Other computers"))
            .children(history.machines.iter().enumerate().map(|(index, target)| {
                let label = target.destination.clone();
                let forget = target.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(pick(
                        row(
                            format!("ssh-machine-{index}").into(),
                            Glyph::Server,
                            label.clone(),
                            Some("SSH".into()),
                        ),
                        Pick::Machine(target.clone()),
                    )))
                    .child(bind_button_action(
                        design::icon_button(
                            ("forget-ssh-machine", index),
                            Glyph::Close,
                            format!("Remove {label}"),
                        )
                        .xsmall(),
                        cx,
                        move |view, window, cx| {
                            view.confirm_forget_machine(forget.clone(), window, cx)
                        },
                    ))
            }))
            .children(
                self.snapshot
                    .ssh_config_hosts
                    .iter()
                    .filter(|target| !history.machines.contains(target))
                    .map(|target| {
                        pick(
                            row(
                                format!("ssh-config-{}", target.destination).into(),
                                Glyph::Server,
                                target.destination.clone(),
                                Some("SSH config".into()),
                            ),
                            Pick::Machine(target.clone()),
                        )
                    }),
            )
            .child(match &self.machine_form {
                Some(form) => self.inline_form(FormKind::Machine, form, cx),
                None => pick(
                    row(
                        "add-ssh-machine".into(),
                        Glyph::Plus,
                        "Add an SSH machine…".into(),
                        None,
                    ),
                    Pick::AddMachine,
                )
                .into_any_element(),
            })
            .child(section("Shared with you"))
            .child(match &self.join_form {
                Some(form) => self.inline_form(FormKind::Join, form, cx),
                None => pick(
                    row(
                        "show-join-workspace".into(),
                        Glyph::Globe,
                        "Join Workspace…".into(),
                        None,
                    ),
                    Pick::Join,
                )
                .into_any_element(),
            })
            .into_any_element()
    }

    /// An expanded row's field (legacy `InlinePickerInput`): the field, its
    /// action and Cancel, with why the last submit failed below.
    fn inline_form(&self, kind: FormKind, form: &InlineForm, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let (id, glyph, label, action) = match kind {
            FormKind::Machine => ("ssh-command", Glyph::Server, "SSH command", "Connect"),
            FormKind::Join => (
                "pairing-code",
                Glyph::Globe,
                "Pairing code",
                "Join workspace",
            ),
        };
        let error = form.error.clone().or_else(|| match kind {
            FormKind::Join if form.submitted => {
                self.snapshot.join_error.as_deref().map(str::to_owned)
            }
            _ => None,
        });
        div()
            .id(id)
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .h(ui_px(ROW_HEIGHT + 4.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded(ui_px(6.0))
                    .bg(theme.surface[2])
                    .child(design::icon(if error.is_some() {
                        Glyph::CircleAlert
                    } else {
                        glyph
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&form.input).small().aria_label(label)),
                    )
                    .child(bind_button_action(
                        design::icon_button(format!("{id}-submit"), Glyph::ArrowRight, action)
                            .xsmall(),
                        cx,
                        move |view, _, cx| view.submit_form(kind, cx),
                    ))
                    .child(bind_button_action(
                        design::icon_button(format!("{id}-cancel"), Glyph::Close, "Cancel")
                            .xsmall(),
                        cx,
                        move |view, _, cx| {
                            match kind {
                                FormKind::Machine => view.machine_form = None,
                                FormKind::Join => view.join_form = None,
                            }
                            cx.notify();
                        },
                    )),
            )
            .children(error.map(|error| {
                div()
                    .id(format!("{id}-error"))
                    .role(Role::Alert)
                    .aria_label(SharedString::from(error.clone()))
                    .px_2()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .into_any_element()
    }

    /// Connect (an SSH command) or Join workspace (a pairing code).
    fn submit_form(&mut self, kind: FormKind, cx: &mut Context<Self>) {
        let form = match kind {
            FormKind::Machine => self.machine_form.as_mut(),
            FormKind::Join => self.join_form.as_mut(),
        };
        let Some(form) = form else {
            return;
        };
        let value = zeroize::Zeroizing::new(form.input.read(cx).unmask_value().to_string());
        let request = match kind {
            FormKind::Machine => match value.trim().parse::<SshTarget>() {
                Ok(target) => Some(Request::OpenMachineFolder(target)),
                Err(error) => {
                    form.error = Some(format!("Check the SSH command. {error}"));
                    None
                }
            },
            FormKind::Join if value.trim().is_empty() => {
                form.error = Some("Enter an invitation code.".into());
                None
            }
            FormKind::Join => Some(Request::JoinWorkspace(value)),
        };
        if let Some(request) = request {
            form.error = None;
            form.submitted = true;
            if kind == FormKind::Machine {
                // The machine folder dialog takes over, as legacy closes
                // the picker when a machine is picked.
                self.machine_form = None;
                self.workspace_picker_open = false;
            }
            self.request(request, cx);
        }
        cx.notify();
    }

    /// Opens a picker field: Add an SSH machine… or Join Workspace… (with a
    /// pairing link's code, when one was opened with the app). The other
    /// field folds back to its row, as legacy keeps one open.
    pub(super) fn open_picker_form(
        &mut self,
        join: Option<zeroize::Zeroizing<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match join {
            Some(code) => {
                self.machine_form = None;
                self.join_form = Some(InlineForm::new(
                    FormKind::Join,
                    code.to_string(),
                    window,
                    cx,
                ));
            }
            None => {
                self.join_form = None;
                self.machine_form = Some(InlineForm::new(
                    FormKind::Machine,
                    String::new(),
                    window,
                    cx,
                ));
            }
        }
        cx.notify();
    }

    /// Legacy asks before forgetting a machine; its workspaces stay listed.
    fn confirm_forget_machine(
        &mut self,
        target: SshTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!(
                "Remove {}? Its workspaces stay in the sidebar.",
                target.destination
            ),
            None,
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| {
                    view.request(Request::ForgetMachine(target), cx)
                });
            }
        })
        .detach();
    }

    /// The ways to open a workspace: the picker below the sidebar's plus
    /// button, or the keyboard in the one the welcome screen shows.
    pub(super) fn toggle_workspace_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.snapshot.screen, Screen::Welcome) {
            window.focus(&self.picker_focus, cx);
        } else {
            self.workspace_picker_open = !self.workspace_picker_open;
        }
        cx.notify();
    }

    /// Folds the picker and its fields (legacy `closeWorkspacePicker`).
    pub(super) fn close_workspace_picker(&mut self) {
        self.workspace_picker_open = false;
        self.machine_form = None;
        self.join_form = None;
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
                            move |view, event: &MouseDownEvent, window, cx| {
                                // A question the picker asked is not a press
                                // elsewhere.
                                if window.has_active_prompt() {
                                    return;
                                }
                                if trigger
                                    .get()
                                    .is_some_and(|bounds| bounds.contains(&event.position))
                                {
                                    return;
                                }
                                view.close_workspace_picker();
                                cx.notify();
                            },
                        ))
                        .child(self.workspace_picker(cx))
                        .map(|card| design::dialog("workspace-picker-popover", card)),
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

    fn run_pick(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        match pick {
            // The fields stay in the picker; the native folder dialog keeps
            // it until a folder is chosen.
            Pick::AddMachine => return self.open_picker_form(None, window, cx),
            Pick::Join => {
                return self.open_picker_form(Some(Default::default()), window, cx);
            }
            Pick::Folder => return self.choose_folder(cx),
            _ => {}
        }
        self.close_workspace_picker();
        match pick {
            Pick::Machine(target) => self.request(Request::OpenMachineFolder(target), cx),
            Pick::Workspace(workspace) if self.workspace_on_canvas() == Some(&workspace) => {
                cx.notify()
            }
            Pick::Workspace(workspace) => self.switch_workspace(workspace, cx),
            Pick::AddMachine | Pick::Join | Pick::Folder => {}
        }
    }
}
