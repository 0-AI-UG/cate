use super::{Request, WorkspacesView, bind_button_action};
use cate_desktop::{
    DesktopSshReleaseConfig, DesktopWorkspaces, DeviceSshMachines, MachineBootstrap,
    PreparedMachine, PreparedWorkspace, SshAskpassClient,
};
use cate_protocol::machine_folders::{FolderListing, MAX_NAME_BYTES};
use cate_transport::machine::{MachineTarget, SshTarget};
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, Role, ScrollHandle, Window,
    base::{Disableable, StyledExt},
    component::{
        button::Button,
        input::{Input, InputState},
    },
    div,
    prelude::*,
};
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio::time::Instant;

pub(super) const MACHINE_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) struct RemoteMachine {
    pub target: MachineTarget,
    machine: PreparedMachine,
    data_root: String,
}

impl RemoteMachine {
    pub async fn prepare(
        workspaces: &DesktopWorkspaces,
        target: MachineTarget,
        launcher: PathBuf,
        catalog: Option<Arc<DesktopSshReleaseConfig>>,
        askpass: SshAskpassClient,
    ) -> io::Result<Self> {
        if !matches!(target, MachineTarget::Ssh(_)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Choose an SSH machine",
            ));
        }
        let (machine, data_root) = workspaces
            .prepare_machine(
                MachineBootstrap {
                    target: target.clone(),
                    launcher,
                    askpass: Some(askpass),
                },
                catalog.as_deref(),
                Instant::now() + MACHINE_TIMEOUT,
            )
            .await?;
        Ok(Self {
            target,
            machine,
            data_root,
        })
    }

    pub fn prepared(&self) -> PreparedWorkspace<'_> {
        PreparedWorkspace {
            machine: &self.machine,
            data_root: self.data_root.clone(),
        }
    }

    pub async fn browse(
        &self,
        machines: &DeviceSshMachines,
        path: Option<&str>,
    ) -> io::Result<FolderListing> {
        self.machine
            .browse(machines, path, Instant::now() + MACHINE_TIMEOUT)
            .await
    }

    pub async fn create_folder(
        &self,
        machines: &DeviceSshMachines,
        parent: &str,
        name: &str,
    ) -> io::Result<FolderListing> {
        if name.trim().is_empty()
            || matches!(name, "." | "..")
            || name.contains('/')
            || name.chars().any(char::is_control)
            || name.len() > MAX_NAME_BYTES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Enter one folder name up to {MAX_NAME_BYTES} bytes."),
            ));
        }
        let path = format!("{}/{name}", parent.trim_end_matches('/'));
        let deadline = Instant::now() + MACHINE_TIMEOUT;
        let canonical = self
            .machine
            .create_folder(&path, deadline)
            .await
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Could not create the folder. {error}"),
                )
            })?;
        self.machine
            .browse(machines, Some(&canonical), deadline)
            .await
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("The folder was created but could not be listed. {error}"),
                )
            })
    }
}

#[derive(Clone)]
pub(super) struct PickerScreen {
    pub generation: u64,
    pub targets: Arc<[SshTarget]>,
    pub listing: Option<Arc<FolderListing>>,
    pub busy: bool,
}

impl PartialEq for PickerScreen {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.busy == other.busy
            && Arc::ptr_eq(&self.targets, &other.targets)
            && match (&self.listing, &other.listing) {
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                (None, None) => true,
                _ => false,
            }
    }
}

pub(super) enum PickerAction {
    Connect(SshTarget),
    Browse(String),
    CreateFolder(String),
    Open,
}

impl PickerScreen {
    pub fn accepts(&self, generation: u64) -> bool {
        !self.busy && self.generation == generation
    }
}

pub(super) struct PickerInputs {
    target: Entity<InputState>,
    folder: Entity<InputState>,
    new_folder: Entity<InputState>,
    scroll: ScrollHandle,
}

impl PickerInputs {
    fn new(window: &mut Window, cx: &mut Context<WorkspacesView>) -> Self {
        Self {
            target: cx.new(|cx| {
                InputState::new(window, cx).placeholder("SSH alias, user@host, or SSH command")
            }),
            folder: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Absolute path or path from the machine home")
            }),
            new_folder: cx.new(|cx| InputState::new(window, cx).placeholder("New folder name")),
            scroll: ScrollHandle::new(),
        }
    }
}

pub(super) fn render(
    screen: &PickerScreen,
    inputs: &mut Option<PickerInputs>,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let inputs = inputs.get_or_insert_with(|| PickerInputs::new(window, cx));
    let generation = screen.generation;
    let mut content = div().w_full().min_h_0().flex().flex_col().gap_2();
    if let Some(listing) = &screen.listing {
        let folder = inputs.folder.clone();
        let new_folder = inputs.new_folder.clone();
        let current = &listing.path;
        let up = current.rsplit_once('/').map(
            |(parent, _)| {
                if parent.is_empty() { "/" } else { parent }
            },
        );
        let entries = div()
            .id("remote-folder-list")
            .track_scroll(&inputs.scroll)
            .overflow_y_scroll()
            .max_h(gpui_kit::px(245.0))
            .flex()
            .flex_col()
            .gap_1()
            .children(listing.folders.iter().enumerate().map(|(index, name)| {
                let path = format!("{}/{name}", current.trim_end_matches('/'));
                bind_button_action(
                    Button::new(("remote-folder", index))
                        .label(name.clone())
                        .disabled(screen.busy),
                    cx,
                    move |view, _, cx| {
                        view.request(
                            Request::Picker(generation, PickerAction::Browse(path.clone())),
                            cx,
                        )
                    },
                )
            }));
        content = content
            .child(
                div()
                    .id("remote-folder-path")
                    .role(Role::Label)
                    .aria_value(current.clone())
                    .font_semibold()
                    .child(current.clone()),
            )
            .child(
                Input::new(&inputs.folder)
                    .aria_label("Remote folder path")
                    .disabled(screen.busy),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(bind_button_action(
                        Button::new("remote-browse-path")
                            .label("Go to Folder")
                            .disabled(screen.busy),
                        cx,
                        move |view, _, cx| {
                            let path = folder.read(cx).value().to_string();
                            if !path.is_empty() {
                                view.request(
                                    Request::Picker(generation, PickerAction::Browse(path)),
                                    cx,
                                );
                            }
                        },
                    ))
                    .when_some(
                        up.filter(|parent| *parent != current.as_str()),
                        |row, parent| {
                            let parent = parent.to_owned();
                            row.child(bind_button_action(
                                Button::new("remote-parent")
                                    .label("Parent Folder")
                                    .disabled(screen.busy),
                                cx,
                                move |view, _, cx| {
                                    view.request(
                                        Request::Picker(
                                            generation,
                                            PickerAction::Browse(parent.clone()),
                                        ),
                                        cx,
                                    )
                                },
                            ))
                        },
                    )
                    .child(bind_button_action(
                        Button::new("remote-open")
                            .label("Open This Folder")
                            .disabled(screen.busy),
                        cx,
                        move |view, _, cx| {
                            view.request(Request::Picker(generation, PickerAction::Open), cx)
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&inputs.new_folder)
                                .aria_label("New folder name")
                                .disabled(screen.busy),
                        ),
                    )
                    .child(bind_button_action(
                        Button::new("remote-create-folder")
                            .label("Create Folder")
                            .disabled(screen.busy),
                        cx,
                        move |view, _, cx| {
                            let name = new_folder.read(cx).value().to_string();
                            view.request(
                                Request::Picker(generation, PickerAction::CreateFolder(name)),
                                cx,
                            );
                        },
                    )),
            )
            .child(entries)
            .when(listing.incomplete, |view| {
                view.child("Some folders were omitted. Enter a path to browse them.")
            });
    } else {
        let target = inputs.target.clone();
        content = content
            .child(
                Input::new(&inputs.target)
                    .aria_label("SSH target")
                    .disabled(screen.busy),
            )
            .child(bind_button_action(
                Button::new("remote-connect")
                    .label("Connect")
                    .disabled(screen.busy),
                cx,
                move |view, _, cx| match target.read(cx).value().parse() {
                    Ok(target) => view.request(
                        Request::Picker(generation, PickerAction::Connect(target)),
                        cx,
                    ),
                    Err(error) => {
                        view.input_error = Some(format!("Check the SSH target. {error}"));
                        cx.notify();
                    }
                },
            ))
            .children(screen.targets.iter().enumerate().map(|(index, target)| {
                let target = target.clone();
                let label = target
                    .format_command()
                    .unwrap_or_else(|_| target.destination.clone());
                bind_button_action(
                    Button::new(("saved-ssh-machine", index))
                        .label(label)
                        .disabled(screen.busy),
                    cx,
                    move |view, _, cx| {
                        view.request(
                            Request::Picker(generation, PickerAction::Connect(target.clone())),
                            cx,
                        )
                    },
                )
            }));
    }
    content
        .when(screen.busy, |view| {
            view.child("Waiting for the SSH machine…")
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_ignores_in_flight_and_superseded_actions() {
        let mut screen = PickerScreen {
            generation: 7,
            targets: Arc::from([]),
            listing: None,
            busy: false,
        };
        assert!(screen.accepts(7));
        screen.busy = true;
        assert!(!screen.accepts(7));
        screen.generation = 8;
        screen.busy = false;
        assert!(!screen.accepts(7));
        assert!(screen.accepts(8));
    }
}
