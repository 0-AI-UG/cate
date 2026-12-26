//! The workspace picker (legacy `WorkspacePicker`): recent workspaces, then
//! opening a folder, another computer and joining a shared workspace. The
//! Welcome page shows it on its card; over a workspace the sidebar's plus
//! button (Open Workspace…, Command-O) toggles it as a popover below the
//! button, and an outside click dismisses it. Adding an SSH machine and
//! joining take their codes in the picker's own rows (legacy
//! `InlinePickerInput`); a machine's folders open in the machine folder
//! dialog over the window. The list takes the keyboard when it shows.

use super::{
    WorkspacesView,
    app_menu::RunCommand,
    bind_button_action,
    design::{
        self, ActiveCateTheme, Glyph,
        list_nav::{ListKey, ListNav},
        metrics::{ROW_HEIGHT, TEXT_MD, TEXT_XS},
        ui_px,
    },
    leaving::next_after_close,
    palette::ShellCommand,
    worker::{Request, SavedWorkspaceAction, Screen},
};
use cate_desktop::DesktopWorkspace;
use cate_transport::machine::SshTarget;
use gpui_kit::{
    AnyElement, Bounds, Context, Entity, Focusable, FontWeight, IntoElement, KeyDownEvent, Length,
    MouseButton, MouseDownEvent, ParentElement, Pixels, PromptLevel, Role, SharedString, Styled,
    Subscription, Window, anchored,
    base::{Button, Disableable},
    canvas,
    component::{
        ActiveTheme, Sizable,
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
/// The tallest the list gets in the popover; it scrolls past that.
const POPOVER_LIST: f32 = 460.0;

/// The ways in a picker row runs.
#[derive(Clone)]
enum Pick {
    Workspace(DesktopWorkspace),
    Folder,
    Machine(SshTarget),
    AddMachine,
    Join,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Recent,
    Open,
    Computers,
    Shared,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Recent => "Recent workspaces",
            Self::Open => "Open",
            Self::Computers => "Other computers",
            Self::Shared => "Shared with you",
        }
    }
}

/// A place or an action of the picker (legacy `PickerItem`).
struct PickerRow {
    id: SharedString,
    section: Section,
    glyph: Glyph,
    label: String,
    detail: Option<SharedString>,
    /// The command it is, whose key it shows.
    command: Option<ShellCommand>,
    pick: Pick,
    /// It is remembered and can be removed.
    saved: bool,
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
        let enter = cx.subscribe(&input, move |view, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => view.submit_form(kind, cx),
            // Why the last one failed says nothing about another code.
            InputEvent::Change => {
                if let Some(form) = view.form_mut(kind).as_mut() {
                    form.error = None;
                    form.submitted = false;
                }
                cx.notify();
            }
            _ => {}
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        Self {
            input,
            error: None,
            submitted: false,
            _enter: enter,
        }
    }

    fn has_keyboard(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }
}

impl WorkspacesView {
    /// The picker's rows in the legacy order: what this device remembers, the
    /// most recent first, then the ways to open something else.
    fn picker_rows(&self) -> Vec<PickerRow> {
        let history = &self.snapshot.history;
        let listed_only = history
            .listed
            .iter()
            .filter(|workspace| !history.recent.contains(workspace));
        let remembered = history.recent.iter().chain(listed_only).enumerate();
        let (shared, own): (Vec<_>, Vec<_>) = remembered
            .partition(|(_, workspace)| matches!(workspace, DesktopWorkspace::Direct { .. }));
        let workspace = |section, glyph| {
            move |(index, workspace): (usize, &DesktopWorkspace)| PickerRow {
                id: format!("recent-workspace-{index}").into(),
                section,
                glyph,
                label: history.name(workspace),
                detail: history.computer(workspace).map(Into::into),
                command: None,
                pick: Pick::Workspace(workspace.clone()),
                saved: true,
            }
        };
        let machine = |id: String, target: &SshTarget, detail: &'static str, saved| PickerRow {
            id: id.into(),
            section: Section::Computers,
            glyph: Glyph::Server,
            label: target.destination.clone(),
            detail: Some(detail.into()),
            command: None,
            pick: Pick::Machine(target.clone()),
            saved,
        };
        let action = |id: &'static str, section, glyph, label: &str, pick| PickerRow {
            id: id.into(),
            section,
            glyph,
            label: label.into(),
            detail: None,
            command: None,
            pick,
            saved: false,
        };
        let mut rows: Vec<PickerRow> = own
            .into_iter()
            .map(workspace(Section::Recent, Glyph::Folder))
            .collect();
        rows.push(PickerRow {
            detail: Some("This device".into()),
            command: Some(ShellCommand::OpenFolder),
            ..action(
                "open-folder",
                Section::Open,
                Glyph::Folder,
                "Open Folder…",
                Pick::Folder,
            )
        });
        let machines = history.machines.iter().enumerate();
        rows.extend(
            machines.map(|(index, target)| {
                machine(format!("ssh-machine-{index}"), target, "SSH", true)
            }),
        );
        let configured = self.snapshot.ssh_config_hosts.iter();
        rows.extend(
            configured
                .filter(|target| !history.machines.contains(target))
                .map(|target| {
                    let id = format!("ssh-config-{}", target.destination);
                    machine(id, target, "SSH config", false)
                }),
        );
        rows.push(action(
            "add-ssh-machine",
            Section::Computers,
            Glyph::Plus,
            "Add an SSH computer…",
            Pick::AddMachine,
        ));
        rows.extend(
            shared
                .into_iter()
                .map(workspace(Section::Shared, Glyph::Globe)),
        );
        rows.push(PickerRow {
            command: Some(ShellCommand::JoinWorkspace),
            ..action(
                "show-join-workspace",
                Section::Shared,
                Glyph::Globe,
                "Join Workspace…",
                Pick::Join,
            )
        });
        rows
    }

    /// The field an expanded row shows in its place.
    fn row_form(&self, row: &PickerRow) -> Option<(FormKind, &InlineForm)> {
        match row.pick {
            Pick::AddMachine => Some((FormKind::Machine, self.machine_form.as_ref()?)),
            Pick::Join => Some((FormKind::Join, self.join_form.as_ref()?)),
            _ => None,
        }
    }

    /// Which rows the keyboard can reach: not a field, nor Open Folder while
    /// its panel shows.
    fn picker_enabled(&self, rows: &[PickerRow]) -> Vec<bool> {
        rows.iter()
            .map(|row| match row.pick {
                Pick::Folder => !self.picker_open,
                _ => self.row_form(row).is_none(),
            })
            .collect()
    }

    /// The keyboard of the picker; a field in it keeps its keys.
    fn picker_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let forms = [&self.machine_form, &self.join_form];
        if (forms.into_iter().flatten()).any(|form| form.has_keyboard(window, cx)) {
            return;
        }
        let rows = self.picker_rows();
        let last = rows.len() - 1;
        self.picker_nav.active = self.picker_nav.active.map(|active| active.min(last));
        // A held key that opened the picker must not pick in it.
        let held = event.is_held && event.keystroke.key == "enter";
        let enabled = self.picker_enabled(&rows);
        match self.picker_nav.key(&event.keystroke, &enabled) {
            Some(ListKey::Pick(index)) if !held => {
                self.run_pick(rows[index].pick.clone(), window, cx)
            }
            Some(ListKey::Moved) => {
                if let Some(active) = self.picker_nav.active {
                    self.picker_scroll.scroll_to_item(active);
                }
                cx.notify();
            }
            Some(ListKey::Pick(_)) => {}
            Some(ListKey::Into(_) | ListKey::Back) | None => return,
        }
        cx.stop_propagation();
    }

    /// The picker's list, at most `height` tall, under the legacy section
    /// headings.
    pub(super) fn workspace_picker(
        &self,
        height: impl Into<Length>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let rows = self.picker_rows();
        let enabled = self.picker_enabled(&rows);
        // While a field shows, digits are typed.
        let typing = self.machine_form.is_some() || self.join_form.is_some();
        let active = self
            .picker_nav
            .active
            .map(|active| active.min(rows.len() - 1));
        let sections: Vec<Section> = rows.iter().map(|row| row.section).collect();
        let children = rows.into_iter().enumerate().map(|(index, row)| {
            let first = index == 0 || sections[index - 1] != row.section;
            let last = sections.get(index + 1) != Some(&row.section);
            let shared = row.section == Section::Shared;
            let title = row.section.title();
            let digit = design::digit_of(index, &enabled).filter(|_| !typing);
            let content = match self.row_form(&row) {
                Some((kind, form)) => self.inline_form(kind, form, cx),
                None => {
                    self.picker_row(row, index, active == Some(index), enabled[index], digit, cx)
                }
            };
            div()
                .flex_none()
                .w_full()
                // What others share is set apart as one tinted group.
                .when(shared, |item| {
                    item.px_1()
                        .bg(theme.text_primary.opacity(0.05))
                        .border_l_1()
                        .border_r_1()
                        .border_color(theme.border_subtle)
                        .when(first, |item| item.mt_3().rounded_t(ui_px(8.0)).border_t_1())
                        .when(last, |item| item.rounded_b(ui_px(8.0)).border_b_1().pb_1())
                })
                .when(first, |item| {
                    let heading = design::section_label(title, cx)
                        .id(title)
                        .role(Role::Label)
                        .aria_label(title);
                    item.child(heading.when(shared, |heading| {
                        heading
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                    }))
                })
                .child(content)
        });
        div()
            .id("workspace-picker")
            .track_focus(&self.picker_focus)
            .role(Role::List)
            .aria_label("Open a workspace")
            .on_key_down(cx.listener(Self::picker_key))
            .w_full()
            .max_h(height.into())
            .overflow_y_scroll()
            .track_scroll(&self.picker_scroll)
            .flex()
            .flex_col()
            .children(children)
            .into_any_element()
    }

    fn picker_row(
        &self,
        row: PickerRow,
        index: usize,
        active: bool,
        enabled: bool,
        digit: Option<usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let PickerRow {
            id,
            glyph,
            label,
            detail,
            command,
            pick,
            saved,
            ..
        } = row;
        let keys = command.and_then(|command| design::keys_of(Box::new(RunCommand(command)), cx));
        let remove = saved.then(|| {
            let pick = pick.clone();
            // The button keeps its own keys, but for Escape.
            div()
                .on_key_down(|event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key != "escape" {
                        cx.stop_propagation();
                    }
                })
                .child(bind_button_action(
                    design::icon_button(
                        ("remove-picker-row", index),
                        Glyph::Close,
                        format!("Remove {label}"),
                    )
                    .xsmall(),
                    cx,
                    move |view, window, cx| view.confirm_remove(pick.clone(), window, cx),
                ))
        });
        // A button, so that a row that is off says so; the keyboard stays with
        // the list.
        let content = Button::new(id)
            .focusable(false)
            .disabled(!enabled)
            .accessibility_label(label.clone())
            .justify_start()
            .flex_1()
            .min_w_0()
            .min_h(ui_px(ROW_HEIGHT + 4.0))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded(ui_px(design::metrics::RADIUS))
            .text_size(ui_px(TEXT_MD))
            .text_color(theme.text_primary)
            .when(active, |row| row.bg(theme.hover).aria_active_descendant())
            .when(!enabled, |row| row.opacity(0.5))
            .when(enabled, |row| {
                row.cursor_pointer()
                    .on_mouse_move(cx.listener(move |view, _, _, cx| {
                        if view.picker_nav.active != Some(index) {
                            view.picker_nav.active = Some(index);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.run_pick(pick.clone(), window, cx);
                    }))
            })
            .child(design::icon(glyph))
            .child(div().min_w_0().truncate().child(label))
            .children(detail.map(|detail| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(detail)
            }))
            .child(div().flex_1())
            .children(keys.map(|keys| design::kbd(keys, cx)))
            .children(digit.map(|digit| design::kbd(digit.to_string(), cx)));
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(content)
            .children(remove)
            .into_any_element()
    }

    /// An expanded row's field (legacy `InlinePickerInput`): the field, its
    /// action and Cancel, with why the last submit failed below.
    fn inline_form(&self, kind: FormKind, form: &InlineForm, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let busy = self.form_busy(kind);
        let empty = form.input.read(cx).unmask_value().trim().is_empty();
        let (id, glyph, label, action) = match kind {
            FormKind::Machine => ("ssh-command", Glyph::Server, "SSH command", "Connect"),
            FormKind::Join if busy => ("pairing-code", Glyph::Globe, "Pairing code", "Joining"),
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
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                let typing = view
                    .form_mut(kind)
                    .as_ref()
                    .is_some_and(|form| form.has_keyboard(window, cx));
                if event.keystroke.key != "escape" {
                    // The buttons keep their own keys too.
                    if !typing {
                        cx.stop_propagation();
                    }
                } else if !view.form_busy(kind) {
                    cx.stop_propagation();
                    view.cancel_form(kind, window, cx);
                }
            }))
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
                        div().flex_1().min_w_0().child(
                            Input::new(&form.input)
                                .small()
                                .disabled(busy)
                                .aria_label(label),
                        ),
                    )
                    .child(bind_button_action(
                        design::icon_button(format!("{id}-submit"), Glyph::ArrowRight, action)
                            .xsmall()
                            .loading(busy)
                            .disabled(busy || empty),
                        cx,
                        move |view, _, cx| view.submit_form(kind, cx),
                    ))
                    .child(bind_button_action(
                        design::icon_button(format!("{id}-cancel"), Glyph::Close, "Cancel")
                            .xsmall()
                            .disabled(busy),
                        cx,
                        move |view, window, cx| view.cancel_form(kind, window, cx),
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

    fn form_mut(&mut self, kind: FormKind) -> &mut Option<InlineForm> {
        match kind {
            FormKind::Machine => &mut self.machine_form,
            FormKind::Join => &mut self.join_form,
        }
    }

    /// The code this form sent is being tried.
    fn form_busy(&self, kind: FormKind) -> bool {
        let submitted = self.join_form.as_ref().is_some_and(|form| form.submitted);
        kind == FormKind::Join && submitted && self.snapshot.joining
    }

    /// Folds a field back to its row, which leaves the keyboard on the list.
    fn cancel_form(&mut self, kind: FormKind, window: &mut Window, cx: &mut Context<Self>) {
        *self.form_mut(kind) = None;
        window.focus(&self.picker_focus, cx);
        cx.notify();
    }

    /// Connect (an SSH command) or Join workspace (a pairing code).
    fn submit_form(&mut self, kind: FormKind, cx: &mut Context<Self>) {
        if self.form_busy(kind) {
            return;
        }
        let Some(form) = self.form_mut(kind).as_mut() else {
            return;
        };
        let value = zeroize::Zeroizing::new(form.input.read(cx).unmask_value().to_string());
        if value.trim().is_empty() {
            return;
        }
        let request = match kind {
            FormKind::Machine => match value.trim().parse::<SshTarget>() {
                Ok(target) => Some(Request::OpenMachineFolder(target)),
                Err(error) => {
                    form.error = Some(format!("Check the SSH command. {error}"));
                    None
                }
            },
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

    /// Opens a picker field: Add an SSH computer… or Join Workspace… (with a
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

    /// Asks before a remembered workspace or machine is forgotten.
    fn confirm_remove(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let question = match &pick {
            Pick::Workspace(workspace) => {
                let name = self.snapshot.history.name(workspace);
                if matches!(workspace, DesktopWorkspace::Direct { .. }) {
                    format!(
                        "Remove \"{name}\" from recents and forget its access? Joining again will need a new invite."
                    )
                } else {
                    format!("Remove \"{name}\" from recents?")
                }
            }
            Pick::Machine(target) => format!(
                "Remove {}? Its workspaces stay in the sidebar.",
                target.destination
            ),
            Pick::Folder | Pick::AddMachine | Pick::Join => return,
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            None,
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, cx| view.remove_saved(pick, cx));
            }
        })
        .detach();
    }

    fn remove_saved(&mut self, pick: Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::Machine(target) => self.request(Request::ForgetMachine(target), cx),
            Pick::Workspace(workspace) => {
                // An open one closes first; the next in the list shows.
                let listed = &self.snapshot.history.listed;
                if listed.contains(&workspace) {
                    let closing = vec![workspace.clone()];
                    let next = self
                        .shown_workspace()
                        .and_then(|shown| next_after_close(listed, shown, &closing));
                    self.request(
                        Request::CloseWorkspaces {
                            closing,
                            next,
                            remove: false,
                        },
                        cx,
                    );
                }
                let forget = SavedWorkspaceAction::Forget;
                self.request(Request::SavedWorkspace(workspace, forget), cx);
            }
            Pick::Folder | Pick::AddMachine | Pick::Join => {}
        }
    }

    /// The ways to open a workspace: the picker below the sidebar's plus
    /// button, or the keyboard in the one the welcome screen shows.
    pub(super) fn toggle_workspace_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.snapshot.screen, Screen::Welcome) {
            window.focus(&self.picker_focus, cx);
        } else {
            self.workspace_picker_open = !self.workspace_picker_open;
            self.picker_nav = ListNav::at(0);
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
                        .occlude()
                        .p_2()
                        .rounded(ui_px(8.0))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .bg(theme.surface[1])
                        .shadow_lg()
                        // The dialog has the keyboard until a field takes it.
                        .on_key_down(cx.listener(Self::picker_key))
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
                        .child(self.workspace_picker(ui_px(POPOVER_LIST), cx))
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
