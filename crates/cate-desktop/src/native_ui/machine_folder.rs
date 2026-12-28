//! "Open a folder on" another computer, however it is reached (Electron
//! `MachineFolderDialog`): a list dialog that connects to it, then picks or
//! creates the folder and opens it as a workspace. The worker owns the
//! computer; this view shows its state and sends the person's choices.

use super::{
    Request, WorkspacesView, bind_button_action,
    design::{
        self, ActiveCateTheme, Glyph,
        list_nav::{ListKey, ListNav},
        metrics::{ROW_HEIGHT, TEXT_MD, TEXT_XS},
        ui_px,
    },
    status_card::{Progress, progress_view},
    worker::{
        RunningIntent,
        remote::{Added, Overlap},
    },
    workspace_picker::list_hints,
};
use cate_desktop::MachineInstallProgress;
use cate_protocol::machine_folders::FolderListing;
use cate_transport::machine::SshTarget;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, ParentElement,
    PromptButton, PromptLevel, Role, ScrollHandle, SharedString, Styled, Subscription, Window,
    base::{Button, Disableable},
    component::{
        ActiveTheme, Sizable,
        button::ButtonVariants,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
    relative,
};
use std::sync::Arc;
use tokio::sync::oneshot;

const DIALOG_WIDTH: f32 = 560.0;

/// What the dialog shows, as the worker publishes it.
#[derive(Clone)]
pub(super) struct MachineFolderScreen {
    /// Each published state has its own number; actions name the one they
    /// were made in, so a stale action does nothing.
    pub generation: u64,
    /// The computer's key in the list, and its name there.
    pub computer: String,
    pub name: String,
    /// The SSH command that reaches it, for "Try again". None for one
    /// reached over its pairing or WSL.
    pub target: Option<SshTarget>,
    pub step: MachineFolderStep,
    /// How far the runtime install is, while the machine is checked.
    pub install: Option<MachineInstall>,
    pub listing: Option<Arc<FolderListing>>,
    /// The folder opened last on it, where browsing starts.
    pub last: Option<String>,
    /// The listed folder is being opened.
    pub opening: bool,
    /// A listing, folder creation or open runs on the machine.
    pub busy: bool,
    pub error: Option<String>,
}

impl MachineFolderScreen {
    pub fn new(
        computer: String,
        name: String,
        target: Option<SshTarget>,
        step: MachineFolderStep,
        last: Option<String>,
    ) -> Self {
        Self {
            generation: 0,
            computer,
            name,
            target,
            step,
            install: None,
            listing: None,
            last,
            opening: false,
            busy: false,
            error: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum MachineFolderStep {
    /// Reaching the machine and checking its runtime.
    Checking,
    /// Reaching the machine failed; "Try again" starts over.
    Failed(String),
    Browse,
}

/// The runtime install a machine is waiting for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MachineInstall {
    pub machine: String,
    pub progress: MachineInstallProgress,
}

impl MachineInstall {
    pub fn shown(&self) -> Progress {
        let machine = &self.machine;
        let (label, bytes) = match self.progress {
            MachineInstallProgress::Download { received, total } => {
                ("Downloading Cate".into(), Some((received, total)))
            }
            MachineInstallProgress::Upload { sent, total } => {
                (format!("Sending Cate to {machine}"), Some((sent, total)))
            }
            MachineInstallProgress::Install => (format!("Installing Cate on {machine}"), None),
        };
        let mb = |bytes: u64| format!("{:.1}", bytes as f64 / 1_000_000.0);
        Progress {
            label: Some(label),
            share: bytes
                .filter(|(_, total)| *total > 0)
                .map(|(done, total)| (done as f32 / total as f32).clamp(0.0, 1.0)),
            detail: Some(bytes.map_or_else(
                || "Finishing setup".into(),
                |(done, total)| format!("{} of {} MB", mb(done), mb(total)),
            )),
        }
    }
}

pub(super) enum MachineFolderAction {
    Browse(String),
    CreateFolder(String),
    /// Opens the folder at this path as a workspace.
    Open(String),
}

/// A field that stands in for its row while it is typed.
struct Field {
    input: Entity<InputState>,
    _enter: Subscription,
}

/// The dialog's state, kept while one dialog shows.
pub(super) struct MachineFolderInputs {
    /// "Go to a path\u{2026}" while it is open.
    path: Option<Field>,
    new_folder: Option<Field>,
    nav: ListNav,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The listing the list was last set up for.
    shown: Option<Arc<FolderListing>>,
}

#[derive(Clone)]
enum Row {
    OpenThis,
    Folder(String),
    NewFolder,
    GoTo,
    Retry(Option<SshTarget>, String),
}

fn parent_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(cut) if cut > 0 => trimmed[..cut].to_owned(),
        _ => "/".into(),
    }
}

fn join_path(directory: &str, name: &str) -> String {
    if directory.ends_with('/') {
        format!("{directory}{name}")
    } else {
        format!("{directory}/{name}")
    }
}

/// The folders from `/` down to `path`, for the breadcrumb.
fn crumbs(path: &str) -> Vec<(String, String)> {
    let mut out = vec![("/".to_owned(), "/".to_owned())];
    let mut current = String::new();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        current = format!("{current}/{part}");
        out.push((part.to_owned(), current.clone()));
    }
    out
}

impl WorkspacesView {
    /// The folder dialog of another computer.
    pub(super) fn open_computer(
        &mut self,
        key: String,
        ssh: Option<SshTarget>,
        cx: &mut Context<Self>,
    ) {
        let request = match ssh {
            Some(target) => Request::OpenMachineFolder(target),
            None => Request::OpenComputerFolder(key),
        };
        self.request(request, cx);
    }

    /// Goes on after a folder was added to a computer.
    pub(super) fn folder_added(&mut self, added: Arc<Added>, cx: &mut Context<Self>) {
        match &*added {
            Added::Folder(path) => self.request(Request::Open(path.clone()), cx),
            Added::Workspace(workspace) => self.request(Request::OpenSaved(workspace.clone()), cx),
            Added::Overlap(overlap) => {
                self.overlap_question = Some(overlap.clone());
                cx.notify();
            }
            Added::Failed(error) => self.show_error(error.clone(), cx),
        }
    }

    /// Only one of two overlapping folders can be open: asks which.
    pub(super) fn follow_overlap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(overlap) = self.overlap_question.take() else {
            return;
        };
        let name = overlap.name.clone();
        let relation = if overlap.inside {
            "is inside"
        } else {
            "contains"
        };
        let detail =
            format!("This folder {relation} {name}. Only one of them can be open at a time.");
        let mut buttons = vec![PromptButton::new(format!("Close {name} and Open This"))];
        if overlap.inside {
            buttons.push(PromptButton::new(format!("Open {name}")));
        }
        buttons.push(PromptButton::cancel("Cancel"));
        let answer = window.prompt(
            PromptLevel::Critical,
            &format!("{name} is open"),
            Some(&detail),
            &buttons,
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let Ok(answer) = answer.await else { return };
            if answer == 0 {
                let _ = view.update_in(cx, |view, window, cx| {
                    view.close_and_add(overlap, window, cx)
                });
            } else if answer == 1 && overlap.inside {
                let _ = view.update(cx, |view, cx| {
                    view.request(Request::OpenSaved(overlap.other), cx)
                });
            }
        })
        .detach();
    }

    /// Closes the workspace in the way, after asking when work would end,
    /// then adds the folder.
    fn close_and_add(&mut self, overlap: Overlap, window: &mut Window, cx: &mut Context<Self>) {
        let name = overlap.name.clone();
        let (answer, work) = oneshot::channel();
        self.request(
            Request::Running {
                workspace: overlap.other.clone(),
                intent: RunningIntent::Ask(answer),
            },
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(work)) = work.await else {
                let _ = view.update(cx, |view, cx| {
                    view.show_error(format!("Could not close {name}."), cx);
                });
                return;
            };
            if !work.is_empty() {
                let (message, detail) = cate_client::stop_warning(&name, &work);
                let answer = view.update_in(cx, |_, window, cx| {
                    window.prompt(
                        PromptLevel::Critical,
                        &message,
                        Some(&detail),
                        &["Close", "Cancel"],
                        cx,
                    )
                });
                let Ok(answer) = answer else { return };
                if answer.await != Ok(0) {
                    return;
                }
            }
            let _ = view.update(cx, |view, cx| {
                view.request(
                    Request::AddFolder {
                        computer: overlap.computer,
                        root: overlap.root,
                        close: Some(overlap.id),
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    fn machine_folder_action(&mut self, action: MachineFolderAction, cx: &mut Context<Self>) {
        if let Some(screen) = &self.snapshot.machine_folder {
            let generation = screen.generation;
            self.request(Request::MachineFolder(generation, action), cx);
        }
    }

    /// The dialog over the window; `None` while no folder is asked.
    pub(super) fn machine_folder_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(screen) = self.snapshot.machine_folder.clone() else {
            self.machine_folder_inputs = None;
            return None;
        };
        let inputs = self
            .machine_folder_inputs
            .get_or_insert_with(|| MachineFolderInputs {
                path: None,
                new_folder: None,
                nav: ListNav::at(0),
                focus: cx.focus_handle().tab_stop(true),
                scroll: ScrollHandle::new(),
                shown: None,
            });
        if let Some(listing) = &screen.listing
            && !inputs
                .shown
                .as_ref()
                .is_some_and(|shown| Arc::ptr_eq(shown, listing))
        {
            // A clicked row is gone once the next folder lists: the keys
            // stay with the list.
            inputs.shown = Some(listing.clone());
            inputs.nav = ListNav::at(0);
            inputs.path = None;
            inputs.new_folder = None;
            window.focus(&inputs.focus, cx);
        }
        let title = SharedString::from(format!("Open a folder on {}", screen.name));
        let body = self.folder_list(&screen, cx)?;
        Some(Self::list_dialog(
            "machine-folder",
            title,
            DIALOG_WIDTH,
            |view, cx| view.request(Request::CloseMachineFolder, cx),
            cx.listener(Self::folder_key),
            body,
            list_hints(2, false),
            cx,
        ))
    }

    /// Escape leaves a field first, then the dialog.
    pub(super) fn escape_machine_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(inputs) = &mut self.machine_folder_inputs
            && (inputs.new_folder.take().is_some() || inputs.path.take().is_some())
        {
            window.focus(&inputs.focus, cx);
            cx.notify();
        } else if !(self.snapshot.machine_folder.as_ref()).is_some_and(|screen| screen.opening) {
            self.request(Request::CloseMachineFolder, cx);
        }
    }

    fn folder_field(
        &mut self,
        value: String,
        placeholder: &'static str,
        submit: fn(String) -> MachineFolderAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Field {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value)
                .placeholder(placeholder)
        });
        let enter = cx.subscribe(&input, move |view, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let value = input.read(cx).value().trim().to_owned();
                if !value.is_empty() {
                    view.machine_folder_action(submit(value), cx);
                }
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        Field {
            input,
            _enter: enter,
        }
    }

    fn folder_rows(&self, screen: &MachineFolderScreen) -> (Vec<Row>, Vec<bool>) {
        let inputs = self.machine_folder_inputs.as_ref();
        let typing_folder = inputs.is_some_and(|inputs| inputs.new_folder.is_some());
        let typing_path = inputs.is_some_and(|inputs| inputs.path.is_some());
        match (&screen.step, &screen.listing) {
            (MachineFolderStep::Failed(_), _) => (
                vec![Row::Retry(screen.target.clone(), screen.computer.clone())],
                vec![true],
            ),
            (MachineFolderStep::Browse, Some(listing)) => {
                let busy = screen.busy;
                let mut rows = vec![Row::OpenThis];
                rows.extend(listing.folders.iter().cloned().map(Row::Folder));
                rows.extend([Row::NewFolder, Row::GoTo]);
                let enabled = rows
                    .iter()
                    .map(|row| {
                        !busy
                            && match row {
                                Row::NewFolder => !typing_folder,
                                Row::GoTo => !typing_path,
                                _ => true,
                            }
                    })
                    .collect();
                (rows, enabled)
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    fn run_folder_row(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let Some(screen) = self.snapshot.machine_folder.clone() else {
            return;
        };
        let current = screen.listing.as_ref().map(|listing| listing.path.clone());
        match (row, current) {
            (Row::Retry(Some(target), _), _) => {
                self.request(Request::OpenMachineFolder(target), cx)
            }
            (Row::Retry(None, computer), _) => {
                self.request(Request::OpenComputerFolder(computer), cx)
            }
            (Row::OpenThis, Some(path)) => {
                self.machine_folder_action(MachineFolderAction::Open(path), cx)
            }
            (Row::Folder(name), Some(path)) => {
                self.machine_folder_action(MachineFolderAction::Browse(join_path(&path, &name)), cx)
            }
            (Row::NewFolder, Some(_)) => {
                let field = self.folder_field(
                    String::new(),
                    "Folder name",
                    MachineFolderAction::CreateFolder,
                    window,
                    cx,
                );
                if let Some(inputs) = &mut self.machine_folder_inputs {
                    inputs.new_folder = Some(field);
                }
            }
            (Row::GoTo, Some(path)) => self.go_to_path(path, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn go_to_path(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.folder_field(path, "~", MachineFolderAction::Browse, window, cx);
        if let Some(inputs) = &mut self.machine_folder_inputs {
            inputs.path = Some(field);
        }
        cx.notify();
    }

    /// The keyboard of the list; a field in it keeps its keys.
    fn folder_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(screen) = self.snapshot.machine_folder.clone() else {
            return;
        };
        let (rows, enabled) = self.folder_rows(&screen);
        let Some(inputs) = &mut self.machine_folder_inputs else {
            return;
        };
        let typing = [&inputs.path, &inputs.new_folder]
            .into_iter()
            .flatten()
            .any(|field| field.input.read(cx).focus_handle(cx).is_focused(window));
        if typing {
            return;
        }
        let keystroke = &event.keystroke;
        let current = (screen.listing.as_ref())
            .filter(|_| screen.step == MachineFolderStep::Browse && !screen.busy)
            .map(|listing| listing.path.clone());
        if keystroke.key == "l" && keystroke.modifiers.secondary(cx) {
            if let Some(path) = current {
                self.go_to_path(path, window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if keystroke.key == "backspace" && !keystroke.modifiers.modified() {
            if let Some(path) = current {
                let up = parent_path(&path);
                if up != path {
                    self.machine_folder_action(MachineFolderAction::Browse(up), cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        match inputs.nav.key(keystroke, &enabled) {
            Some(ListKey::Pick(index)) if !(event.is_held && keystroke.key == "enter") => {
                self.run_folder_row(rows[index].clone(), window, cx)
            }
            Some(ListKey::Into(index)) => {
                if let Some(row @ Row::Folder(_)) = rows.get(index)
                    && enabled[index]
                {
                    self.run_folder_row(row.clone(), window, cx)
                }
            }
            Some(ListKey::Moved) => {
                if let Some(active) = inputs.nav.active {
                    inputs.scroll.scroll_to_item(active);
                }
                cx.notify();
            }
            Some(ListKey::Pick(_)) => {}
            Some(ListKey::Back) | None => return,
        }
        cx.stop_propagation();
    }

    /// The list, or what stands before it: connecting, installing Cate there
    /// the first time, or why that failed.
    fn folder_list(
        &self,
        screen: &MachineFolderScreen,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.cate().app.clone();
        let inputs = self.machine_folder_inputs.as_ref()?;
        let name = &screen.name;
        let (rows, enabled) = self.folder_rows(screen);
        let active = inputs.nav.active;
        let browsing = screen.step == MachineFolderStep::Browse && screen.listing.is_some();
        let listing = screen.listing.clone();
        let path = listing.as_ref().map(|listing| listing.path.clone());
        let muted = |id: &'static str, role: Role, text: String| {
            div()
                .id(id)
                .role(role)
                .aria_label(SharedString::from(text.clone()))
                .px_2()
                .py_1()
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .child(text)
        };
        let mut list = div()
            .id("machine-folder-list")
            .track_focus(&inputs.focus)
            .track_scroll(&inputs.scroll)
            .role(Role::List)
            .aria_label(if browsing { "Folders" } else { "Setup" })
            .w_full()
            .max_h(relative(0.54))
            .overflow_y_scroll()
            .flex()
            .flex_col();
        match &screen.step {
            MachineFolderStep::Failed(error) => {
                let title = format!("Could not connect to {name}");
                list = list
                    .child(
                        div()
                            .id("machine-folder-status")
                            .role(Role::Alert)
                            .aria_label(SharedString::from(title.clone()))
                            .px_2()
                            .text_color(cx.theme().danger)
                            .child(title),
                    )
                    .child(muted("machine-folder-detail", Role::Label, error.clone()));
            }
            _ if !browsing => {
                let title = if screen.install.is_some() {
                    format!("Setting up {name}")
                } else {
                    format!("Connecting to {name}")
                };
                list = list.child(
                    div()
                        .id("machine-folder-status")
                        .role(Role::Status)
                        .aria_label(SharedString::from(title.clone()))
                        .px_2()
                        .py_1()
                        .child(title),
                );
                if let Some(install) = &screen.install {
                    list = list.child(progress_view(name, &install.shown(), cx));
                }
            }
            _ => {}
        }
        for (index, row) in rows.into_iter().enumerate() {
            // The crumbs head what is in the folder.
            if let (1, Some(path)) = (index, &path) {
                if let Some(error) = &screen.error {
                    list = list.child(
                        muted("machine-folder-error", Role::Alert, error.clone())
                            .text_color(cx.theme().danger),
                    );
                }
                list = list.child(self.folder_crumbs(path, screen.busy, cx));
                if screen.busy && !screen.opening {
                    list = list.child(muted(
                        "machine-folder-loading",
                        Role::Status,
                        "Loading\u{2026}".into(),
                    ));
                } else if listing.as_ref().is_some_and(|l| l.folders.is_empty()) {
                    list = list.child(muted(
                        "machine-folder-empty",
                        Role::Label,
                        "No folders here.".into(),
                    ));
                }
            }
            let field = match row {
                Row::NewFolder => inputs.new_folder.as_ref().map(|f| (f, "New folder name")),
                Row::GoTo => inputs.path.as_ref().map(|f| (f, "Folder path")),
                _ => None,
            };
            if let Some((field, label)) = field {
                list = list.child(
                    div().px_2().py_1().child(
                        Input::new(&field.input)
                            .small()
                            .disabled(screen.busy)
                            .aria_label(label),
                    ),
                );
                continue;
            }
            let (label, detail, glyph) = match &row {
                Row::OpenThis if screen.opening => ("Opening".into(), path.clone(), None),
                Row::OpenThis => ("Open this folder".into(), path.clone(), None),
                Row::Folder(folder) => {
                    let last = path.as_ref().is_some_and(|path| {
                        screen.last.as_deref() == Some(join_path(path, folder).as_str())
                    });
                    (
                        folder.clone(),
                        last.then(|| "opened last".to_owned()),
                        Some(Glyph::Folder),
                    )
                }
                Row::NewFolder => ("New folder\u{2026}".into(), None, Some(Glyph::Plus)),
                Row::GoTo => (
                    "Go to a path\u{2026}".into(),
                    Some("\u{2318}L".to_owned()),
                    None,
                ),
                Row::Retry(..) => ("Try again".into(), None, None),
            };
            let digit = design::digit_of(index, &enabled)
                .filter(|_| browsing && inputs.path.is_none() && inputs.new_folder.is_none());
            let on = enabled[index];
            list = list.child(
                Button::new(("machine-folder-row", index))
                    .focusable(false)
                    .disabled(!on)
                    .accessibility_label(SharedString::from(label.clone()))
                    .justify_start()
                    .flex_none()
                    .w_full()
                    .min_h(ui_px(ROW_HEIGHT + 4.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded(ui_px(design::metrics::RADIUS))
                    .text_size(ui_px(TEXT_MD))
                    .text_color(theme.text_primary)
                    .when(active == Some(index), |row| {
                        row.bg(theme.hover).aria_active_descendant()
                    })
                    .when(on, |button| {
                        button
                            .cursor_pointer()
                            .on_mouse_move(cx.listener(move |view, _, _, cx| {
                                if let Some(inputs) = &mut view.machine_folder_inputs
                                    && inputs.nav.active != Some(index)
                                {
                                    inputs.nav.active = Some(index);
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.run_folder_row(row.clone(), window, cx);
                            }))
                    })
                    .children(glyph.map(design::icon))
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
                    .children(digit.map(|digit| design::kbd(digit.to_string(), cx))),
            );
        }
        Some(list.into_any_element())
    }

    fn folder_crumbs(&self, path: &str, busy: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let up = parent_path(path);
        let can_go_up = up != path;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_1()
            .child(
                div()
                    .id("machine-folder-crumbs")
                    .role(Role::Navigation)
                    .aria_label("Folder")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_x_scroll()
                    .children(
                        crumbs(path)
                            .into_iter()
                            .enumerate()
                            .map(|(index, (name, path))| {
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .when(index > 1, |crumb| {
                                        crumb.child(div().text_color(theme.text_muted).child("/"))
                                    })
                                    .child(bind_button_action(
                                        gpui_kit::component::button::Button::new((
                                            "machine-folder-crumb",
                                            index,
                                        ))
                                        .ghost()
                                        .xsmall()
                                        .label(name)
                                        .disabled(busy),
                                        cx,
                                        move |view, _, cx| {
                                            view.machine_folder_action(
                                                MachineFolderAction::Browse(path.clone()),
                                                cx,
                                            )
                                        },
                                    ))
                            }),
                    ),
            )
            .children(can_go_up.then(|| design::kbd("\u{232b} up", cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_install_names_its_step_and_counts_its_megabytes() {
        let shown = |progress| {
            MachineInstall {
                machine: "u@box".into(),
                progress,
            }
            .shown()
        };
        let upload = shown(MachineInstallProgress::Upload {
            sent: 49_550_000,
            total: 198_200_000,
        });
        assert_eq!(upload.label.as_deref(), Some("Sending Cate to u@box"));
        assert_eq!(upload.share, Some(0.25));
        assert_eq!(upload.detail.as_deref(), Some("49.5 of 198.2 MB"));
        let install = shown(MachineInstallProgress::Install);
        assert_eq!(install.label.as_deref(), Some("Installing Cate on u@box"));
        assert_eq!(install.share, None);
        assert_eq!(install.detail.as_deref(), Some("Finishing setup"));
    }

    #[test]
    fn folder_paths_walk_up_and_down_as_legacy_paths() {
        assert_eq!(parent_path("/home/me/project/"), "/home/me");
        assert_eq!(parent_path("/home"), "/");
        assert_eq!(parent_path("/"), "/");
        assert_eq!(join_path("/", "home"), "/home");
        assert_eq!(join_path("/home", "me"), "/home/me");
        assert_eq!(
            crumbs("/home/me"),
            [("/", "/"), ("home", "/home"), ("me", "/home/me")]
                .map(|(name, path)| (name.to_owned(), path.to_owned()))
        );
    }
}
