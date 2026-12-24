use super::{Inner, State, TerminalOptions, TerminalScreen, conversation::AgentResumeEvidence};
use cate_foundation::{ConfinedDirectory, JsonStore, NativePtySize, StoreError};
use cate_model::{AgentProvider, PanelId, WorktreeId};
use cate_protocol::{terminal_rpc::LaunchPalette, terminal_screen::Size};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::SystemTime};

const MAX_STAMPS: usize = super::MAX_MANAGED_TERMINALS;
const MAX_FILE_BYTES: usize = 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    incarnation: [u8; 16],
    grant: Option<[u8; 16]>,
    workspace: ((u64, u64), SystemTime),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkout: Option<Checkout>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Checkout {
    pub id: WorktreeId,
    pub observation: String,
    pub created: SystemTime,
}

impl Binding {
    /// The same grant, workspace and checkout, in whatever terminal.
    pub(super) fn same_place(&self, other: &Self) -> bool {
        (&self.grant, &self.workspace, &self.checkout)
            == (&other.grant, &other.workspace, &other.checkout)
    }

    pub(super) fn matches_grant(&self, state: &State) -> bool {
        state
            .stored
            .as_ref()
            .is_some_and(|authority| authority.trusted && authority.grant == self.grant)
    }

    pub(super) fn current(
        inner: &Inner,
        state: &State,
        incarnation: [u8; 16],
        checkout: Option<Checkout>,
    ) -> Option<Self> {
        let authority = state
            .stored
            .as_ref()
            .filter(|authority| authority.trusted)?;
        let workspace = ConfinedDirectory::open(inner._endpoint.paths().workspace())
            .ok()?
            .durable_identity()
            .ok()?;
        if workspace.0 != inner.root_identity {
            return None;
        }
        Some(Self {
            incarnation,
            grant: authority.grant,
            workspace,
            checkout,
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
    panel: PanelId,
    pub(super) binding: Binding,
    pub(super) transcript: AgentResumeEvidence,
    size: Size,
    palette: LaunchPalette,
    history_lines: usize,
}

impl Stamp {
    pub(super) fn new(
        panel: PanelId,
        binding: Binding,
        transcript: AgentResumeEvidence,
        screen: &TerminalScreen,
    ) -> Self {
        let native = screen.continuation_size();
        let options = screen.continuation_options();
        Self {
            panel,
            binding,
            transcript,
            size: Size {
                rows: native.rows,
                cols: native.cols,
                pixel_width: native.pixel_width,
                pixel_height: native.pixel_height,
            },
            palette: options.palette.clone(),
            history_lines: options.history_lines,
        }
    }

    pub(super) fn panel(&self) -> &PanelId {
        &self.panel
    }

    pub(super) fn screen(&self, workspace_history: Option<u16>) -> Option<TerminalScreen> {
        let mut screen = TerminalScreen::new_with_workspace_history(
            NativePtySize {
                rows: self.size.rows,
                cols: self.size.cols,
                pixel_width: self.size.pixel_width,
                pixel_height: self.size.pixel_height,
            },
            TerminalOptions {
                history_lines: self.history_lines,
                palette: self.palette.clone(),
            },
            workspace_history,
        )
        .ok()?;
        screen.finished();
        Some(screen)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamps {
    format: u32,
    entries: Vec<Stamp>,
}

impl Stamps {
    fn open(root: &Path, provider: AgentProvider) -> Result<JsonStore<Self>, StoreError> {
        let name = match provider {
            AgentProvider::ClaudeCode => "claude-resume.json",
            AgentProvider::Codex => "codex-resume.json",
            AgentProvider::OpenCode => "opencode-resume.json",
            AgentProvider::Pi => "pi-resume.json",
        };
        JsonStore::new(&root.join(name), MAX_FILE_BYTES, |state: &Self| {
            state.format == 1 && state.entries.len() <= MAX_STAMPS
        })
    }

    pub(super) fn load(root: &Path, provider: AgentProvider) -> Result<Option<Self>, StoreError> {
        Self::open(root, provider)?.read_only()
    }

    pub(super) fn panels(self) -> impl Iterator<Item = PanelId> {
        self.entries.into_iter().map(|stamp| stamp.panel)
    }

    pub(super) fn get(&self, panel: &PanelId) -> Option<&Stamp> {
        self.entries.iter().find(|stamp| &stamp.panel == panel)
    }

    pub(super) fn replace(
        root: &Path,
        provider: AgentProvider,
        panel: &PanelId,
        replacement: Option<Stamp>,
    ) -> Result<(), StoreError> {
        let mut store = Self::open(root, provider)?;
        let mut state = store.load_strict()?.unwrap_or(Self {
            format: 1,
            entries: Vec::new(),
        });
        let previous = state.entries.len();
        state.entries.retain(|stamp| &stamp.panel != panel);
        if let Some(stamp) = replacement {
            if state.entries.len() == MAX_STAMPS {
                state.entries.remove(0);
            }
            state.entries.push(stamp);
        } else if state.entries.len() == previous {
            return Ok(());
        }
        store.save(&state)
    }
}
