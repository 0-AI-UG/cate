//! The workspace picker (Electron `WorkspacePicker`): recent workspaces, then
//! opening a folder (on which computer, once there are several) and connecting
//! to another computer. The welcome page shows it on its card; over a
//! workspace "Open…" shows it as a dialog. The list takes the keyboard when
//! it shows.

use super::{
    WorkspacesView,
    app_menu::RunCommand,
    bind_button_action,
    connect_computer::ConnectRequest,
    design::{
        self, ActiveCateTheme, Glyph,
        list_nav::{ListKey, ListNav},
        metrics::{TEXT_MD, TEXT_TITLE, TEXT_XS},
        ui_px,
    },
    message_dialog,
    palette::ShellCommand,
    worker::Screen,
};
use cate_client::ComputerKind;
use cate_desktop::DesktopWorkspace;
use cate_transport::machine::SshTarget;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, KeyDownEvent, Length, ParentElement, Role, SharedString,
    Styled, Window, base::Button, component::Sizable, div, prelude::*, relative,
};

const DIALOG_WIDTH: f32 = 380.0;

/// The ways in a picker row runs.
#[derive(Clone)]
enum Pick {
    Workspace(DesktopWorkspace),
    Folder,
    /// The folders of a computer, with its SSH command when that reaches it.
    Computer(String, Option<SshTarget>),
    Connect,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Recent,
    Open,
    OpenOn,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Recent => "Recent workspaces",
            Self::Open => "Open",
            Self::OpenOn => "Open a folder on",
        }
    }
}

/// A place or an action of the picker (Electron `PickerItem`).
struct PickerRow {
    id: SharedString,
    section: Section,
    label: String,
    detail: Option<SharedString>,
    /// The command it is, whose key it shows.
    command: Option<ShellCommand>,
    pick: Pick,
    /// Its computer can be asked to remove it.
    saved: bool,
}

impl WorkspacesView {
    /// What the computers list, the last opened first, then the ways to open
    /// something else.
    fn picker_rows(&self) -> Vec<PickerRow> {
        let history = &self.snapshot.history;
        let several = history.sidebar.len() > 1;
        let mut rows: Vec<PickerRow> = history
            .recent
            .iter()
            .enumerate()
            .map(|(index, workspace)| PickerRow {
                id: format!("recent-workspace-{index}").into(),
                section: Section::Recent,
                label: history.name(workspace),
                detail: history
                    .on_computer(workspace)
                    .filter(|_| several)
                    .map(|listed| listed.computer.name.clone().into()),
                command: None,
                pick: Pick::Workspace(workspace.clone()),
                saved: history.changeable(workspace),
            })
            .collect();
        let section = if several {
            Section::OpenOn
        } else {
            Section::Open
        };
        let open = |id: SharedString, label: String, command, pick| PickerRow {
            id,
            section,
            label,
            detail: None,
            command,
            pick,
            saved: false,
        };
        let here = history
            .sidebar
            .iter()
            .find(|one| one.computer.kind == ComputerKind::This);
        rows.push(open(
            "open-folder".into(),
            match here {
                Some(here) if several => format!("{}\u{2026}", here.computer.name),
                _ => "Open Folder\u{2026}".into(),
            },
            Some(ShellCommand::OpenFolder),
            Pick::Folder,
        ));
        for one in &history.sidebar {
            let computer = &one.computer;
            if computer.kind == ComputerKind::This {
                continue;
            }
            let ssh = (computer.key.strip_prefix("ssh:")).and_then(|command| command.parse().ok());
            rows.push(open(
                format!("open-on-{}", computer.key).into(),
                format!("{}\u{2026}", computer.name),
                None,
                Pick::Computer(computer.key.clone(), ssh),
            ));
        }
        rows.push(open(
            "connect-computer-row".into(),
            "Connect to a Computer\u{2026}".into(),
            None,
            Pick::Connect,
        ));
        rows
    }

    /// Which rows the keyboard can reach: not Open Folder while its panel
    /// shows.
    fn picker_enabled(&self, rows: &[PickerRow]) -> Vec<bool> {
        rows.iter()
            .map(|row| !(self.picker_open && matches!(row.pick, Pick::Folder)))
            .collect()
    }

    /// The keyboard of the picker.
    fn picker_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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
        let rows = self.picker_rows();
        let enabled = self.picker_enabled(&rows);
        let active = self
            .picker_nav
            .active
            .map(|active| active.min(rows.len() - 1));
        let sections: Vec<Section> = rows.iter().map(|row| row.section).collect();
        let children = rows.into_iter().enumerate().map(|(index, row)| {
            let first = index == 0 || sections[index - 1] != row.section;
            let title = row.section.title();
            let digit = design::digit_of(index, &enabled);
            div()
                .flex_none()
                .w_full()
                .when(first, |item| {
                    item.child(
                        design::section_label(title, cx)
                            .id(title)
                            .role(Role::Label)
                            .aria_label(title),
                    )
                })
                .child(self.picker_row(
                    row,
                    index,
                    active == Some(index),
                    enabled[index],
                    digit,
                    cx,
                ))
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
                    move |view, window, cx| view.remove_recent(pick.clone(), window, cx),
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
            .min_h(ui_px(32.0))
            .flex()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py(ui_px(6.0))
            .rounded(ui_px(design::metrics::RADIUS))
            .text_size(ui_px(TEXT_MD))
            .text_color(theme.text_primary)
            .when(active, |row| {
                row.bg(theme.text_primary.opacity(0.07))
                    .aria_active_descendant()
            })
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

    /// The X of a recent workspace removes it from its computer, after the
    /// same question as the sidebar's.
    fn remove_recent(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        if let Pick::Workspace(workspace) = pick {
            self.remove_workspaces(vec![workspace], window, cx);
        }
    }

    /// "Open\u{2026}": the dialog over a workspace, or the keyboard in the picker
    /// the welcome page shows.
    pub(super) fn toggle_workspace_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.snapshot.screen, Screen::Welcome) {
            window.focus(&self.picker_focus, cx);
        } else {
            self.workspace_picker_open = !self.workspace_picker_open;
            self.picker_nav = ListNav::at(0);
        }
        cx.notify();
    }

    pub(super) fn close_workspace_picker(&mut self) {
        self.workspace_picker_open = false;
    }

    /// The picker over a workspace; `None` while it is closed, and while a
    /// computer's folders show, which it comes back from.
    pub(super) fn open_dialog(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.workspace_picker_open || self.snapshot.machine_folder.is_some() {
            return None;
        }
        let height = window.viewport_size().height * 0.54;
        Some(Self::list_dialog(
            "workspace-picker-dialog",
            "Open a workspace".into(),
            DIALOG_WIDTH,
            |view, _| view.close_workspace_picker(),
            cx.listener(Self::picker_key),
            self.workspace_picker(height, cx),
            list_hints(2, false),
            cx,
        ))
    }

    /// A compact dialog holding a list (Electron `ListDialog`): its title,
    /// the list and the keys that work in it. Escape and a press beside it
    /// close it.
    #[expect(clippy::too_many_arguments, reason = "the parts of one dialog")]
    pub(super) fn list_dialog(
        id: &'static str,
        title: SharedString,
        width: f32,
        close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        keys: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
        body: AnyElement,
        hints: Vec<(String, &'static str)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let outside = std::rc::Rc::new(close);
        div()
            .id(id)
            .absolute()
            .inset_0()
            .occlude()
            // Only outside the card, which hides the backdrop from the pointer.
            .on_click(cx.listener(move |view, _, window, cx| {
                // A question the list asked is not a press elsewhere.
                if !window.has_active_prompt() {
                    outside(view, cx);
                    cx.notify();
                }
            }))
            .bg(design::backdrop())
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_none().h(relative(0.12)))
            .child(
                div()
                    .id(SharedString::from(format!("{id}-card")))
                    .role(Role::Dialog)
                    .aria_label(title.clone())
                    .occlude()
                    .w(ui_px(width))
                    .max_w(relative(0.92))
                    .max_h(relative(0.76))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(ui_px(design::metrics::RADIUS_DIALOG))
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(design::dialog_border())
                    .bg(theme.surface[1])
                    .shadow(design::modal_shadow())
                    .on_key_down(keys)
                    .child(
                        div()
                            .flex_none()
                            .px_4()
                            .pt_3()
                            .pb_1()
                            .text_size(ui_px(TEXT_TITLE))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}-body")))
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_1p5()
                            .pb_1p5()
                            .pt_0p5()
                            .child(body),
                    )
                    .when(!hints.is_empty(), |card| {
                        card.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap_3()
                                .border_t(crate::native_ui::design::HAIRLINE)
                                .border_color(gpui_kit::hsla(0.0, 0.0, 1.0, 0.07))
                                .bg(gpui_kit::hsla(0.0, 0.0, 1.0, 0.025))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .px_4()
                                .py(ui_px(6.0))
                                .text_size(ui_px(11.5))
                                .text_color(theme.text_muted)
                                .children(hints.into_iter().map(|(key, does)| {
                                    message_dialog::key_hint(&key, does.into(), cx)
                                })),
                        )
                    })
                    .map(|card| design::dialog(format!("{id}-card"), card)),
            )
            .into_any_element()
    }

    fn run_pick(&mut self, pick: Pick, _: &mut Window, cx: &mut Context<Self>) {
        match pick {
            // The native folder dialog keeps the picker until a folder is
            // chosen.
            Pick::Folder => return self.choose_folder(cx),
            // It steps aside for the computer's folders.
            Pick::Computer(key, ssh) => return self.open_computer(key, ssh, cx),
            Pick::Connect => return self.open_connect(ConnectRequest::default(), cx),
            Pick::Workspace(_) => {}
        }
        self.close_workspace_picker();
        match pick {
            Pick::Workspace(workspace) if self.workspace_on_canvas() == Some(&workspace) => {
                cx.notify()
            }
            Pick::Workspace(workspace) => self.switch_workspace(workspace, cx),
            Pick::Folder | Pick::Computer(..) | Pick::Connect => {}
        }
    }
}

/// The keys of a list with `rows` to pick from, digits shown where its rows
/// take them, and Escape.
pub(super) fn list_hints(rows: usize, digits: bool) -> Vec<(String, &'static str)> {
    let several = rows > 1;
    let mut hints = Vec::new();
    if several {
        hints.push(("\u{2191}\u{2193}".to_owned(), "Navigate"));
    }
    if rows > 0 {
        hints.push(("Enter".to_owned(), "Select"));
    }
    if several && digits {
        hints.push((format!("1\u{2013}{}", rows.min(9)), "Pick"));
    }
    hints.push(("Esc".to_owned(), "Close"));
    hints
}
