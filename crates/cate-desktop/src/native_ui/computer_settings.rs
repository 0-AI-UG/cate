//! What the settings window and Share show of one computer: its settings,
//! devices, agent CLIs and GitHub account. They are the computer's, so this
//! runs beside the screens, with a workspace open or none.
use super::{
    github_account::{GitHubAccount, GitHubAccountIntent, GitHubAccountScreen},
    pull_requests::GitHubClient,
    worker::Snapshot,
    workspace_settings::{
        WorkspaceSettingsIntent, WorkspaceSettingsOwner, WorkspaceSettingsScreen,
    },
    workspace_share::{ShareIntent, ShareScreen, WorkspaceShare},
};
use cate_client::THIS_COMPUTER;
use cate_desktop::{ComputerLink, ComputerList, toggle_keep_awake};
use cate_protocol::{
    RpcErrorCode,
    github_rpc::PullRequestsResult,
    github_rpc::{GitHubConnection, GitHubLoginOperation, GitHubLoginState},
    repository_rpc::RepositoryRemote,
    runtime_rpc::AgentSetupRun,
    terminal_rpc::AgentSetup,
};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};

/// Between looks at what only asking again shows.
const TICK: Duration = Duration::from_secs(1);
/// Devices are read again this many ticks apart.
const REREAD_TICKS: u32 = 5;

pub(super) enum ComputerIntent {
    /// The settings window shows this computer; none when it closed.
    Show(Option<String>),
    Settings(WorkspaceSettingsIntent),
    /// Share of the computer `key`, else of the one shown.
    Share {
        key: Option<String>,
        intent: ShareIntent,
    },
    Github(GitHubAccountIntent),
    CancelAgentSetup(u64),
    /// The shortcut while no workspace shows: this computer's keep awake.
    ToggleKeepAwake,
}

/// The worker's way to the computer settings.
pub(super) struct ComputerIntents {
    pub(super) sender: mpsc::UnboundedSender<ComputerIntent>,
    /// Out while the settings run.
    pub(super) incoming: Option<mpsc::UnboundedReceiver<ComputerIntent>>,
}

impl Default for ComputerIntents {
    fn default() -> Self {
        let (sender, incoming) = mpsc::unbounded_channel();
        Self {
            sender,
            incoming: Some(incoming),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct ComputerScreen {
    pub(super) key: String,
    /// This device, which the computer's list of devices leaves out.
    pub(super) device: String,
    pub(super) settings: WorkspaceSettingsScreen,
    pub(super) share: ShareScreen,
    pub(super) github: Arc<GitHubAccountScreen>,
    pub(super) agents: Option<Vec<AgentSetup>>,
    /// Its installs and sign-ins.
    pub(super) setups: Vec<AgentSetupRun>,
}

#[derive(Default)]
struct Owners {
    settings: WorkspaceSettingsOwner,
    share: WorkspaceShare,
    github: GitHubAccount,
    link: Option<ComputerLink>,
}

#[derive(Default)]
struct ComputerSettings {
    key: Option<String>,
    /// The settings window is open.
    settings_open: bool,
    owners: Owners,
    ticks: u32,
}

impl ComputerSettings {
    fn turn_to(&mut self, key: String, computers: &ComputerList) {
        if self.key.as_ref() != Some(&key) {
            self.owners = Owners::default();
            computers.wake(&key);
            self.key = Some(key);
        }
    }

    /// The pages watch what they show while the window is open.
    fn watch(&mut self) {
        let open = self.settings_open;
        self.owners
            .settings
            .act(None, WorkspaceSettingsIntent::Show(open));
        self.owners.github.act(GitHubAccountIntent::Watch(open));
    }

    fn act(&mut self, intent: ComputerIntent, computers: &ComputerList) {
        match intent {
            ComputerIntent::Show(Some(key)) => {
                self.turn_to(key, computers);
                self.settings_open = true;
                self.watch();
            }
            ComputerIntent::Show(None) => {
                self.settings_open = false;
                self.watch();
            }
            ComputerIntent::Settings(intent) => {
                let link = self.owners.link.as_mut();
                self.owners.settings.act(link.map(|link| link as _), intent);
            }
            ComputerIntent::Share { key, intent } => {
                if let Some(key) = key {
                    self.turn_to(key, computers);
                    self.watch();
                }
                self.owners.share.act(self.owners.link.as_mut(), intent);
            }
            ComputerIntent::Github(intent) => self.owners.github.act(intent),
            ComputerIntent::CancelAgentSetup(id) => {
                if let Some(link) = self.owners.link.as_mut() {
                    link.cancel_agent_setup(id);
                }
            }
            ComputerIntent::ToggleKeepAwake => {
                let computers = computers.clone();
                tokio::spawn(async move {
                    // Nothing shows it here, so there is nothing to report to.
                    let _ = toggle_keep_awake(computers, THIS_COMPUTER.to_owned()).await;
                });
            }
        }
    }

    fn reconcile(&mut self, computers: &ComputerList) {
        if !self.settings_open && !self.owners.share.screen().open {
            self.key = None;
            self.owners = Owners::default();
        }
        let Some(key) = self.key.as_ref() else { return };
        let connected = computers.read(|list| list.computer(key).is_some_and(|it| it.live));
        let owners = &mut self.owners;
        if !connected {
            owners.link = None;
        } else if owners.link.is_none() {
            let mut link = ComputerLink::new(computers.clone(), key.clone());
            link.ask_epoch();
            if self.settings_open {
                link.request_agents();
            }
            owners.link = Some(link);
        }
        owners
            .settings
            .reconcile(owners.link.as_mut().map(|link| link as _));
        owners.share.reconcile(owners.link.as_mut());
        if let Some(link) = owners.link.as_mut() {
            owners.github.reconcile(link);
        }
    }

    fn tick(&mut self) {
        self.ticks = self.ticks.wrapping_add(1);
        let Some(link) = self.owners.link.as_mut() else {
            return;
        };
        link.ask_epoch();
        // It waits for the next change, so asking again is cheap.
        if self.settings_open {
            link.request_agents();
        }
        if self.ticks.is_multiple_of(REREAD_TICKS) {
            self.owners.share.refresh();
        }
    }

    fn screen(&self, device: &str) -> Option<ComputerScreen> {
        Some(ComputerScreen {
            key: self.key.clone()?,
            device: device.to_owned(),
            settings: self.owners.settings.screen().clone(),
            share: self.owners.share.screen().clone(),
            github: Arc::clone(self.owners.github.screen()),
            agents: self
                .owners
                .link
                .as_ref()
                .and_then(|link| link.agents().cloned()),
            setups: self
                .owners
                .link
                .as_ref()
                .map_or_else(Vec::new, |link| link.agent_setups().to_vec()),
        })
    }
}

async fn answered(link: &mut Option<ComputerLink>) {
    match link {
        Some(link) => link.wait().await,
        None => std::future::pending().await,
    }
}

pub(super) async fn run(
    computers: ComputerList,
    device: String,
    mut intents: mpsc::UnboundedReceiver<ComputerIntent>,
    updates: watch::Sender<Snapshot>,
) -> Infallible {
    let mut state = ComputerSettings::default();
    let mut list = computers.subscribe();
    let mut tick = tokio::time::interval(TICK);
    loop {
        state.reconcile(&computers);
        let screen = state.screen(&device);
        updates.send_if_modified(|snapshot| {
            if snapshot.computer.as_deref() == screen.as_ref() {
                return false;
            }
            snapshot.computer = screen.map(Arc::new);
            true
        });
        tokio::select! {
            Some(intent) = intents.recv() => state.act(intent, &computers),
            () = answered(&mut state.owners.link) => {}
            Ok(()) = list.changed() => {}
            _ = tick.tick(), if state.key.is_some() => state.tick(),
        }
    }
}

impl GitHubClient for ComputerLink {
    fn request_list(&mut self, _: bool) -> bool {
        false
    }
    fn take_list(&mut self) -> Option<Result<PullRequestsResult, RpcErrorCode>> {
        None
    }
    fn request_remotes(&mut self) -> bool {
        false
    }
    fn take_remotes(&mut self) -> Option<Result<Vec<RepositoryRemote>, RpcErrorCode>> {
        None
    }
    fn request_login(&mut self, operation: GitHubLoginOperation) -> bool {
        ComputerLink::request_login(self, operation)
    }
    fn take_login(&mut self) -> Option<Result<GitHubLoginState, RpcErrorCode>> {
        ComputerLink::take_login(self)
    }
    fn request_connection(&mut self) -> bool {
        ComputerLink::request_connection(self)
    }
    fn connection_requested(&self) -> bool {
        ComputerLink::connection_requested(self)
    }
    fn take_connection(&mut self) -> Option<Result<GitHubConnection, RpcErrorCode>> {
        ComputerLink::take_connection(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::ClientDeclaration;
    use cate_test_support::TestRun;

    #[tokio::test]
    async fn an_answer_given_about_one_computer_does_not_reach_the_next() {
        let run = TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
        let computers = ComputerList::open(
            run.root().to_owned(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "test".into(),
                features: Vec::new(),
            },
        )
        .await
        .unwrap();
        let mut settings = ComputerSettings::default();
        let share = |key: &str| ComputerIntent::Share {
            key: Some(key.into()),
            intent: ShareIntent::Toggle,
        };
        settings.act(share("one"), &computers);
        let asked = settings.owners.share.screen().scope.clone();
        settings.act(share("other"), &computers);
        assert!(settings.owners.share.screen().open);
        // Confirmations carry the scope, so the earlier one is ignored.
        assert!(asked != settings.owners.share.screen().scope);
    }
}
