use super::{PowerIntent, RETRY_DELAY, Request, WorkspacesView};
use crate::native_ui::design;
use cate_client::ReconnectState;
use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    RpcErrorCode,
    runtime_rpc::{
        LifetimeActivity, LifetimeActivityChange, LifetimeChange, LifetimeSnapshot, RuntimeMachine,
    },
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, Role,
    base::Disableable,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
        switch::Switch,
    },
    div,
    prelude::*,
};
use std::sync::Arc;
use tokio::time::Instant;

const READ_ERROR: &str = "Could not read the workspace's settings. Retrying…";

/// What happens when the person closes the workspace or Cate (Electron
/// `CloseChoice` over `keepRunningWhile`): stop it, finish what's running
/// (agents, and commands unless left out), or always stay available. Every
/// choice but always keeps `clients`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum CloseChoice {
    Stop,
    Finish { commands: bool },
    Always,
}

impl CloseChoice {
    /// The choice `snapshot` is, or `None` for any other (custom) policy.
    fn of(snapshot: &LifetimeSnapshot) -> Option<Self> {
        let LifetimeActivity {
            agents,
            commands,
            clients,
        } = snapshot.activity;
        match (snapshot.always_available, agents, commands, clients) {
            (true, ..) => Some(Self::Always),
            (false, true, commands, true) => Some(Self::Finish { commands }),
            (false, false, false, true) => Some(Self::Stop),
            _ => None,
        }
    }

    /// The policy this choice sets from `snapshot`. Always keeps the
    /// activity as it is: being always available overrides it.
    fn target(self, snapshot: &LifetimeSnapshot) -> Target {
        let activity = |agents, commands| LifetimeActivity {
            agents,
            commands,
            clients: true,
        };
        match self {
            Self::Stop => Target {
                always: false,
                activity: activity(false, false),
            },
            Self::Finish { commands } => Target {
                always: false,
                activity: activity(true, commands),
            },
            Self::Always => Target {
                always: true,
                activity: snapshot.activity,
            },
        }
    }
}

/// The policy a choice is moving to; the runtime takes it in up to two
/// changes, activity first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    always: bool,
    activity: LifetimeActivity,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct LifetimeScreen {
    snapshot: Option<Arc<LifetimeSnapshot>>,
    target: Option<Target>,
    updating: bool,
    error: Option<&'static str>,
    retry: Option<Instant>,
}

impl LifetimeScreen {
    pub(super) fn retry_deadline(&self) -> Option<Instant> {
        self.retry
    }

    pub(super) fn error(&self) -> Option<&'static str> {
        self.error
    }

    pub(super) fn reset_observation(&mut self, client: Option<&mut LocalReconnectSession>) {
        self.snapshot = None;
        self.target = None;
        self.error = None;
        self.retry = None;
        if let Some(client) = client {
            client.cancel_lifetime_observation();
        }
    }

    pub(super) fn choose(&mut self, client: &mut LocalReconnectSession, choice: CloseChoice) {
        let Some(snapshot) = self.snapshot.as_deref().filter(|_| !self.updating) else {
            return;
        };
        self.target = Some(choice.target(snapshot));
        self.send_next(client);
    }

    /// Sends the next change toward the target, or clears a reached one.
    fn send_next(&mut self, client: &mut LocalReconnectSession) {
        let (Some(snapshot), Some(target)) = (self.snapshot.as_deref(), self.target) else {
            return;
        };
        let sent = if snapshot.activity != target.activity {
            client.change_lifetime_activity(&LifetimeActivityChange {
                epoch: snapshot.epoch.clone(),
                expected_revision: snapshot.revision,
                activity: target.activity,
            })
        } else if snapshot.always_available != target.always {
            client.change_lifetime_availability(&LifetimeChange {
                epoch: snapshot.epoch.clone(),
                expected_revision: snapshot.revision,
                always_available: target.always,
            })
        } else {
            false
        };
        if sent {
            self.updating = true;
            self.error = None;
        } else {
            self.target = None;
        }
    }

    pub(super) fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>, open: bool) {
        let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        else {
            self.snapshot = None;
            self.target = None;
            if std::mem::take(&mut self.updating) && open {
                self.error = Some("The connection closed before the setting was saved.");
            }
            self.retry = None;
            return;
        };
        let reply = client.take_lifetime_reply();
        if let Some(reply) = reply {
            let updating = std::mem::take(&mut self.updating);
            if open {
                let epoch = client
                    .session()
                    .core()
                    .projection()
                    .map(|projection| &projection.confirmed().epoch);
                match reply {
                    Ok(snapshot) if epoch == Some(&snapshot.epoch) => {
                        if self.snapshot.as_deref() != Some(&snapshot) {
                            self.snapshot = Some(Arc::new(snapshot));
                        }
                        if self.error == Some(READ_ERROR) {
                            self.error = None;
                        }
                        if updating {
                            self.send_next(client);
                        }
                    }
                    Err(error) if updating => {
                        self.snapshot = None;
                        self.target = None;
                        self.error = Some(if error.code == RpcErrorCode::Conflict {
                            "The setting changed elsewhere. Pick again."
                        } else {
                            "Could not change the setting."
                        });
                    }
                    _ => {
                        self.snapshot = None;
                        self.target = None;
                        self.error = Some(READ_ERROR);
                        self.retry = Some(Instant::now() + RETRY_DELAY);
                    }
                }
            }
        }
        if open && !self.updating && self.retry.is_none_or(|retry| retry <= Instant::now()) {
            self.retry = None;
            client.observe_lifetime(self.snapshot.as_deref().map(LifetimeSnapshot::cursor));
        }
    }
}

/// The computer the workspace runs on, as the page's sentences name it.
#[derive(Clone, Copy)]
pub(super) struct Computer<'a> {
    name: Option<&'a str>,
    /// It does not sleep on its own. Unknown reads as one that sleeps.
    pub server: bool,
}

impl<'a> Computer<'a> {
    pub fn of(machine: Option<&'a RuntimeMachine>) -> Self {
        Self {
            name: machine.and_then(RuntimeMachine::name),
            server: machine.is_some_and(|machine| !machine.sleeps),
        }
    }

    pub fn name(self) -> &'a str {
        self.name.unwrap_or("its computer")
    }
}

/// Electron's descriptions, worded for a computer that sleeps or a server.
fn description(choice: Option<CloseChoice>, computer: Computer<'_>) -> String {
    let server = computer.server;
    match choice {
        Some(CloseChoice::Stop) => {
            "Closing the workspace or quitting Cate stops it, after asking when something is still running. It keeps running while another device uses it.".into()
        }
        Some(CloseChoice::Finish { commands }) => {
            let work = if commands { "Agents and commands" } else { "Agents" };
            if server {
                format!("{work} keep going until they are done, then it stops. Opening it over SSH starts it again.")
            } else {
                let name = computer.name.unwrap_or("Its computer");
                format!("{work} keep going until they are done. {name} stays awake until then, then sleeps as usual.")
            }
        }
        Some(CloseChoice::Always) if server => {
            "Keeps running so collaborators and your other devices can connect at any time.".into()
        }
        Some(CloseChoice::Always) => format!(
            "Keeps running and keeps {} awake, so collaborators and your other devices can connect at any time. Uses more battery.",
            computer.name()
        ),
        None => {
            "Set by hand in this workspace's settings.json. Picking another option replaces it.".into()
        }
    }
}

fn commands_description(computer: Computer<'_>) -> String {
    if computer.server {
        "Builds, dev servers and scripts keep it running too.".into()
    } else {
        format!(
            "Builds, dev servers and scripts keep it running too and {} awake.",
            computer.name()
        )
    }
}

/// Who cannot connect any more under `choice`.
fn hint(choice: Option<CloseChoice>, paired: &[String], computer: Computer<'_>) -> Option<String> {
    if choice == Some(CloseChoice::Always) {
        return None;
    }
    let names = super::paired::names(paired)?;
    Some(if computer.server {
        format!("{names} cannot connect once the workspace stops.")
    } else {
        format!(
            "{names} cannot connect once the workspace stops or {} sleeps.",
            computer.name()
        )
    })
}

fn label(choice: Option<CloseChoice>, server: bool) -> &'static str {
    match choice {
        Some(CloseChoice::Stop) => "Stop it",
        Some(CloseChoice::Finish { .. }) => "Finish running work",
        Some(CloseChoice::Always) if server => "Keep available (recommended)",
        Some(CloseChoice::Always) => "Keep available",
        None => "Custom",
    }
}

/// The choices in order. A server is meant to stay available: that comes first.
fn options(current: Option<CloseChoice>, server: bool) -> Vec<CloseChoice> {
    // Choosing Finish again keeps the commands setting.
    let finish = current
        .filter(|choice| matches!(choice, CloseChoice::Finish { .. }))
        .unwrap_or(CloseChoice::Finish { commands: true });
    if server {
        vec![CloseChoice::Always, CloseChoice::Stop, finish]
    } else {
        vec![CloseChoice::Stop, finish, CloseChoice::Always]
    }
}

/// The After closing row and, for Finish, Include terminal commands, once
/// the policy is known.
pub(super) fn render(
    screen: &LifetimeScreen,
    paired: &[String],
    computer: Computer<'_>,
    folder: &cate_desktop::DesktopWorkspace,
    cx: &Context<WorkspacesView>,
) -> Option<AnyElement> {
    let snapshot = screen.snapshot.as_deref()?;
    let current = CloseChoice::of(snapshot);
    let server = computer.server;
    let choose = {
        let entity = cx.entity().downgrade();
        let folder = folder.clone();
        move |choice: CloseChoice, cx: &mut gpui_kit::App| {
            let _ = entity.update(cx, |view, cx| {
                view.request(
                    Request::Power {
                        folder: folder.clone(),
                        intent: PowerIntent::Lifetime(choice),
                    },
                    cx,
                );
            });
        }
    };
    let pick = choose.clone();
    let dropdown = Button::new("availability-after-closing")
        .outline()
        .small()
        .label(label(current, server))
        .accessibility_label(format!("After closing: {}", label(current, server)))
        .disabled(screen.updating)
        .icon(design::icon(design::Glyph::ChevronDown))
        .dropdown_menu(move |mut menu, _, _| {
            for choice in options(current, server) {
                let pick = pick.clone();
                menu = menu.item(
                    PopupMenuItem::new(label(Some(choice), server))
                        .checked(Some(choice) == current)
                        .on_click(move |_, _, cx| pick(choice, cx)),
                );
            }
            if current.is_none() {
                menu = menu.item(PopupMenuItem::new(label(None, server)).checked(true));
            }
            menu
        });
    let stay = choose.clone();
    let page = div()
        .flex()
        .flex_col()
        .child(design::setting_row(
            "After closing",
            Some(description(current, computer).into()),
            dropdown,
            cx,
        ))
        .when_some(hint(current, paired, computer), |page, hint| {
            page.child(
                div()
                    .id("availability-paired-hint")
                    .role(Role::Group)
                    .aria_label(hint.clone())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .py_2()
                    .text_size(design::ui_px(design::metrics::TEXT_XS))
                    .text_color(cx.theme().warning)
                    .child(hint)
                    .child(
                        Button::new("availability-stay-available")
                            .link()
                            .xsmall()
                            .label("Stay available")
                            .disabled(screen.updating)
                            .on_click(move |_, _, cx| stay(CloseChoice::Always, cx)),
                    ),
            )
        })
        .when_some(
            match current {
                Some(CloseChoice::Finish { commands }) => Some(commands),
                _ => None,
            },
            |page, commands| {
                page.child(design::setting_row(
                    "Include terminal commands",
                    Some(commands_description(computer).into()),
                    Switch::new("availability-include-commands")
                        .checked(commands)
                        .disabled(screen.updating)
                        .accessibility_label("Include terminal commands")
                        .on_click(move |_, _, cx| {
                            choose(
                                CloseChoice::Finish {
                                    commands: !commands,
                                },
                                cx,
                            )
                        }),
                    cx,
                ))
            },
        );
    Some(page.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;

    fn snapshot(
        always_available: bool,
        agents: bool,
        commands: bool,
        clients: bool,
    ) -> LifetimeSnapshot {
        LifetimeSnapshot {
            epoch: EpochId::new("availability-choice").unwrap(),
            revision: 1,
            always_available,
            activity: LifetimeActivity {
                agents,
                commands,
                clients,
            },
        }
    }

    #[test]
    fn paired_devices_are_named_unless_the_workspace_stays_available() {
        let devices = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let stop = Some(CloseChoice::Stop);
        let unknown = Computer::of(None);
        assert_eq!(hint(stop, &[], unknown), None);
        assert_eq!(
            hint(Some(CloseChoice::Always), &devices(&["Phone"]), unknown),
            None
        );
        assert_eq!(
            hint(stop, &devices(&["Phone"]), unknown).unwrap(),
            "Phone cannot connect once the workspace stops or its computer sleeps."
        );
        assert!(
            hint(None, &devices(&["Phone", "Pad"]), unknown)
                .unwrap()
                .starts_with("Phone and Pad cannot connect")
        );
        assert!(
            hint(stop, &devices(&["Phone", "Pad", "Book"]), unknown)
                .unwrap()
                .starts_with("3 paired devices cannot connect")
        );
    }

    #[test]
    fn the_page_names_a_computer_that_sleeps_and_never_talks_of_sleep_on_a_server() {
        let finish = Some(CloseChoice::Finish { commands: true });
        let always = Some(CloseChoice::Always);
        let paired = ["Phone".to_owned()];
        let laptop = RuntimeMachine::new("MacBook.local", true);
        let laptop = Computer::of(Some(&laptop));
        assert_eq!(
            description(finish, laptop),
            "Agents and commands keep going until they are done. MacBook stays awake until then, then sleeps as usual."
        );
        assert!(description(always, laptop).contains("keeps MacBook awake"));
        assert!(commands_description(laptop).ends_with("too and MacBook awake."));
        assert!(
            hint(finish, &paired, laptop)
                .unwrap()
                .ends_with("or MacBook sleeps.")
        );
        assert_eq!(options(finish, false)[0], CloseChoice::Stop);

        let server = RuntimeMachine::new("vps-1", false);
        let server = Computer::of(Some(&server));
        assert_eq!(options(finish, true)[0], CloseChoice::Always);
        assert_eq!(label(always, true), "Keep available (recommended)");
        for text in [
            description(finish, server),
            description(always, server),
            commands_description(server),
            hint(finish, &paired, server).unwrap(),
        ] {
            for word in ["awake", "sleep", "battery"] {
                assert!(!text.contains(word), "{text}");
            }
        }

        // Unknown reads as one that sleeps.
        let unknown = Computer::of(None);
        assert!(description(finish, unknown).contains("done. Its computer stays awake"));
        assert!(description(always, unknown).contains("keeps its computer awake"));
    }

    #[test]
    fn close_choices_read_the_policy_as_electron_names_it() {
        assert_eq!(
            CloseChoice::of(&snapshot(false, false, false, true)),
            Some(CloseChoice::Stop)
        );
        assert_eq!(
            CloseChoice::of(&snapshot(false, true, true, true)),
            Some(CloseChoice::Finish { commands: true })
        );
        assert_eq!(
            CloseChoice::of(&snapshot(false, true, false, true)),
            Some(CloseChoice::Finish { commands: false })
        );
        assert_eq!(
            CloseChoice::of(&snapshot(true, false, true, false)),
            Some(CloseChoice::Always)
        );
        for custom in [
            snapshot(false, false, true, false),
            snapshot(false, false, true, true),
            snapshot(false, true, true, false),
            snapshot(false, false, false, false),
        ] {
            assert_eq!(CloseChoice::of(&custom), None, "{:?}", custom.activity);
        }
    }

    #[test]
    fn each_choice_sets_its_triggers_and_always_keeps_the_activity() {
        let current = snapshot(false, false, true, false);
        for choice in [
            CloseChoice::Stop,
            CloseChoice::Finish { commands: true },
            CloseChoice::Finish { commands: false },
        ] {
            let target = choice.target(&current);
            let reached = snapshot(
                target.always,
                target.activity.agents,
                target.activity.commands,
                target.activity.clients,
            );
            assert_eq!(CloseChoice::of(&reached), Some(choice));
        }
        assert_eq!(
            CloseChoice::Always.target(&current),
            Target {
                always: true,
                activity: current.activity
            }
        );
    }
}
