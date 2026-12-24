//! "Open a workspace" on an SSH machine (legacy `MachineFolderDialog`): a
//! dialog over the Welcome page or the shown workspace that reaches the
//! machine, then picks or creates the folder to open there. The worker owns
//! the machine; this view shows its state and sends the person's choices.

use super::{
    Request, WorkspacesView, bind_button_action,
    design::{self, ActiveCateTheme, Glyph, metrics::TEXT_XS, ui_px},
    status_card::{Progress, progress_view},
};
use cate_desktop::MachineInstallProgress;
use cate_protocol::machine_folders::FolderListing;
use cate_transport::machine::SshTarget;
use gpui_kit::{
    AnyElement, ClickEvent, Context, Entity, IntoElement, ParentElement, Role, SharedString,
    Styled, Subscription, Window,
    base::{Disableable, Selectable, StyledExt},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use std::sync::Arc;

/// What the dialog shows, as the worker publishes it.
#[derive(Clone)]
pub(super) struct MachineFolderScreen {
    /// Each published state has its own number; actions name the one they
    /// were made in, so a stale action does nothing.
    pub generation: u64,
    pub target: SshTarget,
    pub step: MachineFolderStep,
    /// How far the runtime install is, while the machine is checked.
    pub install: Option<MachineInstall>,
    pub listing: Option<Arc<FolderListing>>,
    /// A listing, folder creation or open runs on the machine.
    pub busy: bool,
    pub error: Option<String>,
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
            MachineInstallProgress::Download { received, total } => (
                "Downloading the Cate runtime".into(),
                Some((received, total)),
            ),
            MachineInstallProgress::Upload { sent, total } => (
                format!("Sending the Cate runtime to {machine}"),
                Some((sent, total)),
            ),
            MachineInstallProgress::Install => {
                (format!("Installing the Cate runtime on {machine}"), None)
            }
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

/// The dialog's fields, kept while one dialog shows.
pub(super) struct MachineFolderInputs {
    path: Entity<InputState>,
    new_folder: Option<(Entity<InputState>, Subscription)>,
    /// The listing whose path the path field was last set to.
    shown: Option<Arc<FolderListing>>,
    /// The listed folder clicked once: its path fills the path field.
    selected: Option<String>,
    _path_enter: Subscription,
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
    fn machine_folder_action(&mut self, action: MachineFolderAction, cx: &mut Context<Self>) {
        if let Some(screen) = &self.snapshot.machine_folder {
            let generation = screen.generation;
            self.request(Request::MachineFolder(generation, action), cx);
        }
    }

    /// The dialog over the window; `None` while no machine folder is asked.
    pub(super) fn machine_folder_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(screen) = self.snapshot.machine_folder.clone() else {
            self.machine_folder_inputs = None;
            return None;
        };
        let inputs = self.machine_folder_inputs.get_or_insert_with(|| {
            let path = cx.new(|cx| InputState::new(window, cx));
            let enter = cx.subscribe(&path, |view, path, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let path = path.read(cx).value().trim().to_owned();
                    if !path.is_empty() {
                        view.machine_folder_action(MachineFolderAction::Browse(path), cx);
                    }
                }
            });
            MachineFolderInputs {
                path,
                new_folder: None,
                shown: None,
                selected: None,
                _path_enter: enter,
            }
        });
        if let Some(listing) = &screen.listing
            && !inputs
                .shown
                .as_ref()
                .is_some_and(|shown| Arc::ptr_eq(shown, listing))
        {
            inputs.shown = Some(listing.clone());
            inputs.selected = None;
            inputs.new_folder = None;
            let path = listing.path.clone();
            inputs
                .path
                .update(cx, |state, cx| state.set_value(path, window, cx));
        }
        let label = screen.target.destination.clone();
        let body = match &screen.step {
            MachineFolderStep::Checking | MachineFolderStep::Failed(_) => {
                self.machine_setup(&screen, &label, cx)
            }
            MachineFolderStep::Browse => self.machine_folders(&screen, cx),
        };
        Some(self.overlay_sized(
            "machine-folder",
            format!("Open a workspace on {label}").into(),
            "Close",
            |view, cx| view.request(Request::CloseMachineFolder, cx),
            None,
            body,
            (560.0, 470.0),
            cx,
        ))
    }

    /// Escape leaves a new folder's name first, then the dialog.
    pub(super) fn escape_machine_folder(&mut self, cx: &mut Context<Self>) {
        let inputs = self.machine_folder_inputs.as_mut();
        if inputs.is_none_or(|inputs| inputs.new_folder.take().is_none()) {
            self.request(Request::CloseMachineFolder, cx);
        }
    }

    /// Before the folders: reaching the machine, or why that failed.
    fn machine_setup(
        &self,
        screen: &MachineFolderScreen,
        label: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let (title, detail) = match &screen.step {
            MachineFolderStep::Failed(error) => {
                (format!("Could not set up {label}"), error.clone())
            }
            _ if screen.install.is_some() => (format!("Setting up {label}"), String::new()),
            _ => (
                format!("Connecting to {label}"),
                "Checking for the Cate runtime there.".to_owned(),
            ),
        };
        let failed = matches!(screen.step, MachineFolderStep::Failed(_));
        let target = screen.target.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_1()
            .child(
                div()
                    .id("machine-folder-status")
                    .role(if failed { Role::Alert } else { Role::Status })
                    .aria_label(title.clone())
                    .font_medium()
                    .when(failed, |title| title.text_color(cx.theme().danger))
                    .child(title),
            )
            .child(match &screen.install {
                Some(install) => progress_view(label, &install.shown(), cx),
                None => div()
                    .id("machine-folder-detail")
                    .role(Role::Label)
                    .aria_label(detail.clone())
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(detail)
                    .into_any_element(),
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(bind_button_action(
                        design::button("machine-folder-cancel", "Cancel").ghost(),
                        cx,
                        |view, _, cx| view.request(Request::CloseMachineFolder, cx),
                    ))
                    .when(failed, |row| {
                        row.child(bind_button_action(
                            design::primary_button("machine-folder-retry", "Try again"),
                            cx,
                            move |view, _, cx| {
                                view.request(Request::OpenMachineFolder(target.clone()), cx)
                            },
                        ))
                    }),
            )
            .into_any_element()
    }

    fn machine_folders(
        &mut self,
        screen: &MachineFolderScreen,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let busy = screen.busy;
        let Some(inputs) = &self.machine_folder_inputs else {
            return div().into_any_element();
        };
        let path_input = inputs.path.clone();
        let selected = inputs.selected.clone();
        let new_folder = inputs.new_folder.as_ref().map(|(input, _)| input.clone());
        let listing = screen.listing.clone();
        let current = listing.as_ref().map(|listing| listing.path.clone());
        let up = current
            .as_deref()
            .map(parent_path)
            .filter(|parent| Some(parent.as_str()) != current.as_deref());
        let crumb_row = div()
            .id("machine-folder-crumbs")
            .role(Role::Navigation)
            .aria_label("Folder")
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_0p5()
            .overflow_x_scroll()
            .children(
                current
                    .as_deref()
                    .map(crumbs)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(index, (name, path))| {
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_0p5()
                            .when(index > 1, |crumb| {
                                crumb.child(div().text_color(theme.text_muted).child("/"))
                            })
                            .child(bind_button_action(
                                Button::new(("machine-folder-crumb", index))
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
            );
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .child(bind_button_action(
                design::icon_button("machine-folder-up", Glyph::ArrowUp, "Up one folder")
                    .disabled(busy || up.is_none()),
                cx,
                move |view, _, cx| {
                    if let Some(up) = up.clone() {
                        view.machine_folder_action(MachineFolderAction::Browse(up), cx)
                    }
                },
            ))
            .child(crumb_row)
            .child(bind_button_action(
                Button::new("machine-folder-new")
                    .ghost()
                    .small()
                    .icon(design::icon(Glyph::Plus))
                    .label("New Folder")
                    .disabled(busy || listing.is_none()),
                cx,
                |view, window, cx| view.show_new_machine_folder(window, cx),
            ));
        let mut rows = Vec::new();
        if let Some(listing) = &listing {
            for (index, name) in listing.folders.iter().enumerate() {
                let parent = &listing.path;
                let path = join_path(parent, name);
                let chosen = selected.as_deref() == Some(name.as_str());
                let name = name.clone();
                let row = Button::new(("machine-folder-row", index))
                    .ghost()
                    .small()
                    .w_full()
                    .icon(design::icon(Glyph::Folder))
                    .label(name.clone())
                    .selected(chosen)
                    .disabled(busy)
                    .child(div().flex_1())
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            view.machine_folder_action(
                                MachineFolderAction::Browse(path.clone()),
                                cx,
                            );
                            return;
                        }
                        if let Some(inputs) = &mut view.machine_folder_inputs {
                            inputs.selected = Some(name.clone());
                            let path = path.clone();
                            inputs
                                .path
                                .update(cx, |state, cx| state.set_value(path, window, cx));
                        }
                        cx.notify();
                    }));
                rows.push(row);
            }
        }
        let empty = listing
            .as_ref()
            .is_some_and(|listing| listing.folders.is_empty() && !busy);
        let list = div()
            .id("machine-folder-list")
            .role(Role::List)
            .aria_label("Folders")
            .h(ui_px(256.0))
            .overflow_y_scroll()
            .rounded(ui_px(8.0))
            .bg(theme.surface[0])
            .p_1()
            .flex()
            .flex_col()
            .gap_0p5()
            .children(new_folder.map(|input| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(design::icon(Glyph::Folder))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&input)
                                .aria_label("New folder name")
                                .disabled(busy),
                        ),
                    )
            }))
            .when(busy, |list| {
                list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child("Loading…"),
                )
            })
            .when(empty, |list| {
                list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child("No folders here."),
                )
            })
            .when(!busy, |list| list.children(rows));
        let open_input = path_input.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_1()
            .child(header)
            .child(list)
            .children(screen.error.clone().map(|error| {
                div()
                    .id("machine-folder-error")
                    .role(Role::Alert)
                    .aria_label(SharedString::from(error.clone()))
                    .text_size(ui_px(TEXT_XS))
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&path_input)
                                .aria_label("Folder path")
                                .disabled(busy),
                        ),
                    )
                    .child(bind_button_action(
                        design::button("machine-folder-cancel", "Cancel").ghost(),
                        cx,
                        |view, _, cx| view.request(Request::CloseMachineFolder, cx),
                    ))
                    .child(bind_button_action(
                        design::primary_button("machine-folder-open", "Open").disabled(busy),
                        cx,
                        move |view, _, cx| {
                            let path = open_input.read(cx).value().trim().to_owned();
                            if !path.is_empty() {
                                view.machine_folder_action(MachineFolderAction::Open(path), cx);
                            }
                        },
                    )),
            )
            .into_any_element()
    }

    fn show_new_machine_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = &mut self.machine_folder_inputs else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        let enter = cx.subscribe(&input, |view, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let name = input.read(cx).value().trim().to_owned();
                if !name.is_empty() {
                    view.machine_folder_action(MachineFolderAction::CreateFolder(name), cx);
                }
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        inputs.new_folder = Some((input, enter));
        cx.notify();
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
        assert_eq!(
            upload.label.as_deref(),
            Some("Sending the Cate runtime to u@box")
        );
        assert_eq!(upload.share, Some(0.25));
        assert_eq!(upload.detail.as_deref(), Some("49.5 of 198.2 MB"));
        let install = shown(MachineInstallProgress::Install);
        assert_eq!(
            install.label.as_deref(),
            Some("Installing the Cate runtime on u@box")
        );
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
