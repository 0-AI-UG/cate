//! The Cmd+K command palette (legacy `app/palette`): the shell's commands,
//! the workspaces, the panels of the shown workspace and its files by name;
//! with no query, the recently opened files instead. GPUI Kit's `Command`
//! filters by label and keywords; this module decides what is listed and
//! what confirming an entry does.

use super::{
    WorkspacesView,
    canvas::{CanvasCommand, PANEL_ACTION_COUNT, PanelAction},
    design::{self, ActiveCateTheme, Glyph},
    shell::SettingsPage,
    sidebar_menu::WorkspaceCommand,
    workspace_label,
};
use cate_desktop::{DesktopWorkspace, LocalReconnectSession};
use cate_model::{
    BROWSER_DEFINITION, CANVAS_DEFINITION, Document, EDITOR_DEFINITION, FilePath, PanelClaim,
    PanelDefinition, PanelId, PanelKind, Placement, REVIEW_DEFINITION, SURFACE_DEFINITION,
    TERMINAL_DEFINITION, WindowId,
};
use cate_protocol::file_rpc::{
    FileEntryKind,
    search::{MAX_SEARCH_MATCHES, Search, SearchMode},
};
use cate_protocol::repository_rpc::Checkouts;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, BoxShadow, Context, Entity, FocusHandle, IntoElement,
    KeyBinding, ParentElement, Styled, Task, Window, actions,
    base::actions::Cancel,
    base::animation::cubic_bezier,
    component::command::{Command as Palette, CommandGroup, CommandItem, CommandState},
    div,
    prelude::*,
    relative,
};
use std::{rc::Rc, time::Duration};

/// How many recently opened files the palette remembers (legacy `MAX`).
const RECENT_FILES: usize = 15;
/// How long typing settles before the palette searches file names.
const SEARCH_DELAY: Duration = Duration::from_millis(200);
/// How long a file name search may take before the palette lists none.
const SEARCH_DEADLINE: Duration = Duration::from_secs(5);

actions!(
    cate_shell,
    [ToggleCommandPalette, OpenSettings, ToggleSidebar]
);

/// The shell's keyboard shortcuts (legacy `BUILTIN_ACTIONS`).
pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(shell_key_bindings());
}

pub(super) fn shell_key_bindings() -> [KeyBinding; 3] {
    [
        KeyBinding::new("cmd-k", ToggleCommandPalette, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-b", ToggleSidebar, None),
    ]
}

/// A shell command the palette can run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ShellCommand {
    OpenRepository,
    ShareWorkspace,
    OpenUsage,
    /// Legacy `openSettings`: the Settings overlay.
    Settings,
    ToggleSidebar,
    /// Legacy `openWorkspace`: toggles the workspace picker.
    OpenWorkspace,
    OpenFolder,
    ConnectComputer,
    /// A canvas command of the menu bar (new panels, Close Panel, layout
    /// history, zoom and panel focus).
    Canvas(CanvasCommand),
    /// Replays the first-run tour (legacy `showTutorial`).
    ShowTutorial,
    /// Legacy `openPullRequests` (Option-Command-G): the Repository view,
    /// which holds the pull request checkout.
    OpenPullRequests,
    /// Reconnects the shown workspace (legacy `reconnectWorkspace`).
    ReconnectWorkspace,
    /// Legacy `toggleKeepAwake` (Option-Command-K): keeps the workspace's
    /// machine awake until its runtime stops, or turns a request off.
    ToggleKeepAwake,
    /// An action of the shown workspace's sidebar menu.
    Workspace(WorkspaceCommand),
    /// An app-level menu bar command.
    App(AppCommand),
    /// A panel definition's command (`PANEL_DEFINITIONS[definition]
    /// .commands[command]`); it acts on the focused panel of that type.
    Panel {
        definition: u8,
        command: u8,
    },
}

/// The menu bar's app-level commands the palette also lists (legacy
/// `BUILTIN_ACTIONS` and `closeWindow`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AppCommand {
    NewWindow,
    CloseWindow,
    CheckForUpdates,
    PreviousWorkspace,
    NextWorkspace,
    WhatsNew,
}

impl AppCommand {
    const ALL: [Self; 6] = [
        Self::NewWindow,
        Self::CloseWindow,
        Self::CheckForUpdates,
        Self::PreviousWorkspace,
        Self::NextWorkspace,
        Self::WhatsNew,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::NewWindow => "New Window",
            Self::CloseWindow => "Close Window",
            Self::CheckForUpdates => "Check for Updates…",
            Self::PreviousWorkspace => "Previous Workspace",
            Self::NextWorkspace => "Next Workspace",
            Self::WhatsNew => "What's New",
        }
    }

    fn action(self) -> Box<dyn gpui_kit::Action> {
        use super::app_menu as menu;
        match self {
            Self::NewWindow => Box::new(menu::NewWindow),
            Self::CloseWindow => Box::new(menu::CloseWindow),
            Self::CheckForUpdates => Box::new(menu::CheckForUpdates),
            Self::PreviousWorkspace => Box::new(menu::PreviousWorkspace),
            Self::NextWorkspace => Box::new(menu::NextWorkspace),
            Self::WhatsNew => Box::new(menu::ShowWhatsNew),
        }
    }
}

impl ShellCommand {
    fn title(self) -> String {
        match self {
            Self::OpenRepository => "Repository / Source Control Changes".into(),
            Self::ShareWorkspace => "Share Computer…".into(),
            Self::OpenUsage => "Usage".into(),
            Self::Settings => "Settings…".into(),
            Self::ToggleSidebar => "Toggle Sidebar".into(),
            Self::OpenWorkspace => "Open Workspace…".into(),
            Self::OpenFolder => "Open Folder…".into(),
            Self::ConnectComputer => "Connect to a Computer…".into(),
            Self::Canvas(command) => command.title().into(),
            Self::ShowTutorial => "Show Tutorial".into(),
            Self::OpenPullRequests => "Pull Requests".into(),
            Self::ReconnectWorkspace => "Reconnect Workspace".into(),
            Self::ToggleKeepAwake => "Toggle Keep Awake".into(),
            Self::Workspace(command) => command.title().into(),
            Self::App(command) => command.title().into(),
            Self::Panel {
                definition,
                command,
            } => panel_command(definition, command)
                .map_or_else(String::new, |(definition, command)| {
                    format!("{}: {}", definition.label, command.title)
                }),
        }
    }

    /// The command a menu bar item runs, when the palette lists it.
    fn from_menu_action(action: &dyn gpui_kit::Action) -> Option<Self> {
        if let Some(super::app_menu::RunCommand(command)) = action.as_any().downcast_ref() {
            return Some(match command {
                Self::Canvas(CanvasCommand::PickRename) => {
                    Self::Canvas(CanvasCommand::Panel(PanelAction::Rename))
                }
                command => *command,
            });
        }
        if action.partial_eq(&ToggleSidebar) {
            return Some(Self::ToggleSidebar);
        }
        if action.partial_eq(&OpenSettings) {
            return Some(Self::Settings);
        }
        AppCommand::ALL
            .into_iter()
            .find(|command| command.action().partial_eq(action))
            .map(Self::App)
    }

    fn glyph(self) -> Glyph {
        match self {
            Self::OpenRepository => Glyph::GitPullRequest,
            Self::ShareWorkspace => Glyph::ShareOut,
            Self::OpenUsage => Glyph::ChartNoAxes,
            Self::Settings => Glyph::Settings,
            Self::Canvas(CanvasCommand::OpenSkillsMenu) => Glyph::Puzzle,
            Self::ToggleSidebar => Glyph::PanelLeft,
            Self::OpenWorkspace => Glyph::Plus,
            Self::OpenFolder => Glyph::FolderOpen,
            Self::ConnectComputer => Glyph::Users,
            Self::Canvas(CanvasCommand::NewTerminal) => Glyph::Terminal,
            Self::Canvas(CanvasCommand::NewFilesPanel) => Glyph::Folders,
            Self::Canvas(CanvasCommand::NewBrowser) => Glyph::Globe,
            Self::Canvas(CanvasCommand::NewReview) => Glyph::GitCompare,
            Self::Canvas(CanvasCommand::NewCanvas) => Glyph::Grid2x2,
            Self::Canvas(CanvasCommand::Panel(PanelAction::Close)) => Glyph::Close,
            Self::Canvas(CanvasCommand::Claimed(PanelClaim::ToggleSearch)) => Glyph::Search,
            Self::Canvas(_) => Glyph::LayoutDashboard,
            Self::ShowTutorial => Glyph::Sparkles,
            Self::OpenPullRequests => Glyph::GitPullRequest,
            Self::ReconnectWorkspace => Glyph::RotateCw,
            Self::ToggleKeepAwake => Glyph::Power,
            Self::Workspace(WorkspaceCommand::Remove | WorkspaceCommand::CloseAllPanels) => {
                Glyph::Close
            }
            Self::Workspace(_) => Glyph::FolderOpen,
            Self::App(AppCommand::NewWindow) => Glyph::Plus,
            Self::App(AppCommand::CloseWindow) => Glyph::Close,
            Self::App(AppCommand::CheckForUpdates) => Glyph::RotateCw,
            Self::App(AppCommand::PreviousWorkspace) => Glyph::ArrowLeft,
            Self::App(AppCommand::NextWorkspace) => Glyph::ArrowRight,
            Self::App(AppCommand::WhatsNew) => Glyph::Sparkles,
            Self::Panel { .. } => Glyph::Command,
        }
    }

    fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Settings => SettingsPage::Appearance.keywords(),
            Self::OpenRepository => &["git", "diff", "changes", "commit"],
            Self::OpenPullRequests => &["git", "pr", "github"],
            Self::ReconnectWorkspace => &["connection", "reload"],
            Self::ToggleKeepAwake => &["power", "sleep", "caffeinate"],
            Self::OpenUsage => &["cost", "tokens"],
            Self::OpenFolder => &["workspace", "project"],
            Self::ConnectComputer => &["share", "invite", "pair"],
            _ => &[],
        }
    }
}

/// Which workspace views exist right now.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Views {
    pub repository: bool,
    /// The actions that can run on the focused panel, by `PanelAction`.
    pub panel: [bool; PANEL_ACTION_COUNT],
    /// What the focused panel claims.
    pub claims: &'static [PanelClaim],
    /// The window shows a canvas, which the tour points at.
    pub canvas_shown: bool,
    /// The shown workspace's computer is not connected, so it cannot be
    /// renamed or removed there.
    pub unchangeable: bool,
}

/// One palette row and what confirming it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Entry {
    Command(ShellCommand),
    Workspace {
        workspace: DesktopWorkspace,
        current: bool,
    },
    /// "New … in …" for a type that runs in a checkout and one of two or more
    /// ready checkouts (legacy `commandItems` over `worktreeChoices`); `None`
    /// is the primary.
    NewPanel {
        kind: PanelKind,
        worktree: Option<cate_model::WorktreeId>,
        label: String,
    },
    Panel {
        panel: PanelId,
        title: String,
        kind: PanelKind,
    },
    /// A workspace file: its name above its workspace-relative path.
    File {
        path: FilePath,
        name: String,
    },
}

impl Entry {
    fn file(path: FilePath) -> Self {
        let label = super::repository::file_path_label(&path);
        let name = label
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(&label)
            .to_owned();
        Self::File { path, name }
    }
}

/// The files a name search found for `query` (the worker's answer).
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FileHits {
    pub query: String,
    pub paths: Vec<FilePath>,
}

/// Searches the workspace's file names for `query` (legacy
/// `runtime.search.files`): files only, at most the protocol's match limit.
/// A failed or slow search lists nothing.
pub(super) async fn search_files(client: &mut LocalReconnectSession, query: &str) -> Vec<FilePath> {
    let request = Search {
        query: query.to_owned(),
        mode: SearchMode::Path,
        case_sensitive: false,
        max_matches: MAX_SEARCH_MATCHES,
        scope: None,
        excludes: Vec::new(),
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    };
    if query.is_empty() || !request.valid() {
        return Vec::new();
    }
    match tokio::time::timeout(SEARCH_DEADLINE, client.search_workspace_files(&request)).await {
        Ok(Ok(result)) => result
            .matches
            .into_iter()
            .filter(|hit| hit.kind == FileEntryKind::File)
            .map(|hit| hit.path)
            .collect(),
        _ => Vec::new(),
    }
}

/// The shown workspace's recently opened files, newest first (legacy
/// `recentFiles`: this client only, in memory). A file counts as opened
/// when an editor panel for it appears, or when the palette opens it.
#[derive(Default)]
pub(super) struct RecentFiles {
    workspace: Option<DesktopWorkspace>,
    open: Vec<FilePath>,
    list: Vec<FilePath>,
}

impl RecentFiles {
    /// Notes the editor panels of the shown workspace; another workspace
    /// starts a fresh list.
    pub(super) fn observe(&mut self, workspace: &DesktopWorkspace, document: Option<&Document>) {
        if self.workspace.as_ref() != Some(workspace) {
            *self = Self {
                workspace: Some(workspace.clone()),
                ..Self::default()
            };
        }
        let Some(document) = document else {
            return;
        };
        let open: Vec<FilePath> = document
            .panels
            .values()
            .filter_map(|panel| panel.editor_file_path())
            .collect();
        for path in &open {
            if !self.open.contains(path) {
                self.record(path.clone());
            }
        }
        self.open = open;
    }

    pub(super) fn record(&mut self, path: FilePath) {
        self.list.retain(|listed| *listed != path);
        self.list.insert(0, path);
        self.list.truncate(RECENT_FILES);
    }

    fn entries(&self, workspace: &DesktopWorkspace) -> Vec<Entry> {
        if self.workspace.as_ref() != Some(workspace) {
            return Vec::new();
        }
        self.list.iter().cloned().map(Entry::file).collect()
    }
}

/// The palette's file section: the recent files without a query, else the
/// files found for exactly this query (none while the search runs).
pub(super) fn file_section(
    query: &str,
    workspace: &DesktopWorkspace,
    recent: &RecentFiles,
    hits: Option<&FileHits>,
) -> Option<(&'static str, Vec<Entry>)> {
    let section = if query.is_empty() {
        ("Recent Files", recent.entries(workspace))
    } else {
        let hits = hits.filter(|hits| hits.query == query)?;
        (
            "Files",
            hits.paths.iter().cloned().map(Entry::file).collect(),
        )
    };
    (!section.1.is_empty()).then_some(section)
}

pub(super) fn kind_label(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Terminal => "Terminal",
        PanelKind::Editor => "Editor",
        PanelKind::Browser => "Browser",
        PanelKind::Review => "Review",
        PanelKind::Canvas => "Canvas",
        PanelKind::Surface => "Panel",
    }
}

fn definition(kind: PanelKind) -> &'static PanelDefinition {
    match kind {
        PanelKind::Terminal => &TERMINAL_DEFINITION,
        PanelKind::Editor => &EDITOR_DEFINITION,
        PanelKind::Browser => &BROWSER_DEFINITION,
        PanelKind::Review => &REVIEW_DEFINITION,
        PanelKind::Canvas => &CANVAS_DEFINITION,
        PanelKind::Surface => &SURFACE_DEFINITION,
    }
}

/// The window a panel shows in: its dock's, or for a canvas panel the
/// window of the Canvas panel that shows its canvas.
fn window_of(document: &Document, panel: &PanelId) -> Option<WindowId> {
    let placements = document.placements().ok()?;
    match placements.get(panel)? {
        Placement::Window { window, .. } => Some(window.clone()),
        Placement::Canvas { canvas, .. } => {
            let (owner, _) = document.panels.iter().find(|(_, record)| {
                record.kind == PanelKind::Canvas && record.canvas.as_ref() == Some(canvas)
            })?;
            match placements.get(owner)? {
                Placement::Window { window, .. } => Some(window.clone()),
                Placement::Canvas { .. } => None,
            }
        }
    }
}

/// Every placed panel in document order: window panel lists, then canvases
/// (Electron `documentOrder`).
fn document_order(document: &Document) -> Vec<&PanelId> {
    let mut windows: Vec<_> = document.windows.iter().collect();
    windows.sort_by_key(|(id, _)| **id != WindowId::main());
    let docked = windows.into_iter().flat_map(|(_, window)| &window.panels);
    let on_canvases = document.canvases.values().flat_map(|canvas| {
        let mut nodes: Vec<_> = canvas.nodes.values().collect();
        nodes.sort_by_key(|node| node.creation);
        nodes.into_iter().flat_map(|node| node.dock.panels())
    });
    docked.chain(on_canvases).collect()
}

/// A panel definition's command by index.
fn panel_command(
    definition: u8,
    command: u8,
) -> Option<(
    &'static super::panel_commands::PanelDefinition,
    &'static super::panel_commands::PanelCommand,
)> {
    let definition = super::panel_commands::PANEL_DEFINITIONS.get(usize::from(definition))?;
    Some((definition, definition.commands.get(usize::from(command))?))
}

/// Whether the workspace palette lists `command` now (legacy action
/// `enabled`): views need their pane, canvas actions a canvas, and the
/// welcome screen's ways in are not offered over a workspace.
fn available(command: ShellCommand, views: Views, canvas: bool) -> bool {
    use cate_model::interaction::CanvasAction::*;
    match command {
        ShellCommand::OpenRepository | ShellCommand::OpenPullRequests => views.repository,
        ShellCommand::ConnectComputer => false,
        ShellCommand::ShowTutorial => views.canvas_shown,
        // Arrow navigation, panning and the selection keys stay keyboard-only
        // (legacy `palette: false`).
        ShellCommand::Canvas(CanvasCommand::Action(
            NavigateUp | NavigateDown | NavigateLeft | NavigateRight | PanUp | PanDown | PanLeft
            | PanRight | SelectAllNodes | DeleteSelection,
        )) => false,
        ShellCommand::Canvas(CanvasCommand::Action(_)) => canvas,
        ShellCommand::Canvas(CanvasCommand::Panel(action)) => views.panel[action as usize],
        ShellCommand::Canvas(CanvasCommand::Claimed(claim)) => views.claims.contains(&claim),
        _ => true,
    }
}

/// The workspace palette's commands: new panels first, then every menu bar
/// command in menu order, then the commands without a menu item (views,
/// settings pages, the remaining canvas actions) and the commands of the
/// workspace's panel types. One list, so the palette offers what the menu
/// bar does.
fn workspace_commands(views: Views, document: Option<&Document>) -> Vec<ShellCommand> {
    fn walk(items: &[gpui_kit::MenuItem], out: &mut Vec<ShellCommand>) {
        for item in items {
            match item {
                gpui_kit::MenuItem::Action { action, .. } => {
                    out.extend(ShellCommand::from_menu_action(action.as_ref()));
                }
                gpui_kit::MenuItem::Submenu(menu) => walk(&menu.items, out),
                _ => {}
            }
        }
    }
    let canvas = document.is_some_and(|document| !document.canvases.is_empty());
    let mut candidates = vec![
        ShellCommand::Canvas(CanvasCommand::NewFilesPanel),
        ShellCommand::Canvas(CanvasCommand::NewTerminal),
        ShellCommand::Canvas(CanvasCommand::NewBrowser),
    ];
    for menu in super::app_menu::menus() {
        walk(&menu.items, &mut candidates);
    }
    candidates.extend([
        ShellCommand::OpenRepository,
        ShellCommand::OpenPullRequests,
        ShellCommand::ShareWorkspace,
        ShellCommand::OpenUsage,
        ShellCommand::ReconnectWorkspace,
        ShellCommand::ToggleKeepAwake,
        ShellCommand::ToggleSidebar,
        ShellCommand::Canvas(CanvasCommand::Undo),
        ShellCommand::Canvas(CanvasCommand::Redo),
        ShellCommand::Canvas(CanvasCommand::OpenSkillsMenu),
        ShellCommand::Canvas(CanvasCommand::Panel(PanelAction::RestartTerminal)),
    ]);
    candidates.extend(
        cate_model::interaction::CANVAS_ACTIONS
            .iter()
            .map(|spec| ShellCommand::Canvas(CanvasCommand::Action(spec.action))),
    );
    candidates.push(ShellCommand::ShowTutorial);
    let kinds: Vec<PanelKind> = document
        .map(|document| document.panels.values().map(|panel| panel.kind).collect())
        .unwrap_or_default();
    for (index, definition) in super::panel_commands::PANEL_DEFINITIONS.iter().enumerate() {
        if kinds
            .iter()
            .any(|kind| kind_label(*kind) == definition.label)
        {
            candidates.extend(
                (0..definition.commands.len()).map(|command| ShellCommand::Panel {
                    definition: index as u8,
                    command: command as u8,
                }),
            );
        }
    }
    let mut commands: Vec<ShellCommand> = Vec::new();
    for command in candidates {
        if available(command, views, canvas) && !commands.contains(&command) {
            commands.push(command);
        }
    }
    commands
}

/// The palette's sections in legacy order: Commands, Workspaces, Panels.
/// Empty sections are left out.
pub(super) fn sections(
    views: Views,
    current: &DesktopWorkspace,
    workspaces: &[DesktopWorkspace],
    document: Option<&Document>,
    git: &Checkouts,
) -> Vec<(&'static str, Vec<Entry>)> {
    let panels_open = document.is_some_and(|document| !document.panels.is_empty());
    let mut commands = workspace_commands(views, document);
    commands.extend(
        WorkspaceCommand::ALL
            .into_iter()
            .filter(|command| command.available(panels_open, !views.unchangeable))
            .map(ShellCommand::Workspace),
    );
    let mut listed: Vec<&DesktopWorkspace> = vec![current];
    listed.extend(workspaces.iter().filter(|workspace| *workspace != current));
    let panels: Vec<Entry> = document
        .map(|document| {
            let mut navigable: Vec<_> = document_order(document)
                .into_iter()
                .filter_map(|id| Some((id, document.panels.get(id)?)))
                .filter(|(_, panel)| definition(panel.kind).navigable)
                .collect();
            // This window's panels first (Electron `panelItems`).
            navigable.sort_by_key(|(id, _)| window_of(document, id) != Some(WindowId::main()));
            navigable
                .into_iter()
                .map(|(id, panel)| Entry::Panel {
                    panel: id.clone(),
                    title: if panel.title.trim().is_empty() {
                        kind_label(panel.kind).to_owned()
                    } else {
                        panel.title.clone()
                    },
                    kind: panel.kind,
                })
                .collect()
        })
        .unwrap_or_default();
    let checkouts = document
        .map(|document| super::canvas::checkout_choices(document, current, git))
        .unwrap_or_default();
    let in_checkouts = [
        &cate_model::EDITOR_DEFINITION,
        &cate_model::TERMINAL_DEFINITION,
        &cate_model::REVIEW_DEFINITION,
    ]
    .into_iter()
    .flat_map(|definition| {
        let title = definition
            .creation_title
            .map_or_else(|| format!("New {}", definition.label), str::to_owned);
        checkouts
            .iter()
            .map(move |(worktree, label)| Entry::NewPanel {
                kind: definition.kind,
                worktree: worktree.clone(),
                label: format!("{title} in {label}"),
            })
    });
    [
        (
            "Commands",
            commands
                .into_iter()
                .map(Entry::Command)
                .chain(in_checkouts)
                .collect(),
        ),
        (
            "Workspaces",
            listed
                .into_iter()
                .map(|workspace| Entry::Workspace {
                    current: workspace == current,
                    workspace: workspace.clone(),
                })
                .collect(),
        ),
        ("Panels", panels),
    ]
    .into_iter()
    .filter(|(_, entries)| !entries.is_empty())
    .collect()
}

/// The palette on the welcome screen: its ways in, then the open and
/// recent workspaces (no workspace is current).
pub(super) fn welcome_sections(listed: &[DesktopWorkspace]) -> Vec<(&'static str, Vec<Entry>)> {
    // Ways in, then the device settings, which need no workspace.
    let commands = [
        ShellCommand::OpenFolder,
        ShellCommand::ConnectComputer,
        ShellCommand::Settings,
    ];
    let workspaces: Vec<_> = listed
        .iter()
        .map(|workspace| Entry::Workspace {
            workspace: workspace.clone(),
            current: false,
        })
        .collect();
    [
        (
            "Commands",
            commands.into_iter().map(Entry::Command).collect(),
        ),
        ("Workspaces", workspaces),
    ]
    .into_iter()
    .filter(|(_, entries)| !entries.is_empty())
    .collect()
}

/// The action a command entry runs: the one its shortcut is bound to.
pub(super) fn command_action(command: ShellCommand) -> Box<dyn gpui_kit::Action> {
    match command {
        ShellCommand::ToggleSidebar => Box::new(ToggleSidebar),
        ShellCommand::Settings => Box::new(OpenSettings),
        ShellCommand::App(command) => command.action(),
        ShellCommand::Panel {
            definition,
            command,
        } => match panel_command(definition, command) {
            Some((_, command)) => command.action(),
            None => Box::new(gpui_kit::NoAction),
        },
        command => Box::new(super::app_menu::RunCommand(command)),
    }
}

fn item(
    entry: &Entry,
    query: Option<&str>,
    history: &super::workspace_list::WorkspaceHistory,
    cx: &App,
) -> CommandItem {
    let muted = cx.cate().app.text_muted;
    match entry {
        Entry::Command(command) => CommandItem::new()
            .label(command.title())
            .icon(design::icon(command.glyph()))
            .keywords(command.keywords().iter().copied())
            // Confirming dispatches it, so the row shows its shortcut.
            .action(command_action(*command)),
        Entry::Workspace { workspace, current } => {
            // Legacy: the workspace's (given) name, its location as detail.
            let name = history.name(workspace);
            let location = workspace_label(workspace);
            let current = *current;
            CommandItem::new()
                .label(name.clone())
                .keywords([location.clone()])
                .keywords(["workspace", "project"])
                .child(move |_, _| {
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(design::ui_px(10.0))
                        // Legacy marks a workspace with a muted dot.
                        .child(
                            div()
                                .flex_none()
                                .size(design::ui_px(10.0))
                                .rounded_full()
                                .bg(muted),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().truncate().child(name.clone()))
                                .when(location != name, |column| {
                                    column.child(
                                        div()
                                            .truncate()
                                            .text_size(design::ui_px(11.0))
                                            .text_color(muted)
                                            .child(location.clone()),
                                    )
                                }),
                        )
                        .when(current, |row| {
                            row.child(
                                div()
                                    .text_size(design::ui_px(design::metrics::TEXT_XS))
                                    .text_color(muted)
                                    .child("Current"),
                            )
                        })
                })
        }
        Entry::File { path, name } => {
            let name = name.clone();
            let relative = super::repository::file_path_label(path);
            let file = cx.cate().app.panel_editor;
            CommandItem::new()
                .label(name.clone())
                // The query that found it: the runtime matches the whole
                // path, which the label alone may not contain.
                .keywords([relative.clone()])
                .keywords(query.map(str::to_owned))
                .child(move |_, _| {
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(design::icon(Glyph::FileText).text_color(file))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().truncate().child(name.clone()))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(design::ui_px(11.0))
                                        .text_color(muted)
                                        .child(relative.clone()),
                                ),
                        )
                })
        }
        Entry::NewPanel { kind, label, .. } => CommandItem::new()
            .label(label.clone())
            .icon(design::icon(design::panel_glyph(*kind)))
            .keywords(["worktree", "checkout"]),
        Entry::Panel { title, kind, .. } => {
            let title = title.clone();
            let kind = *kind;
            CommandItem::new()
                .label(title.clone())
                .keywords([kind_label(kind)])
                .child(move |_, _| {
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(design::icon(design::panel_glyph(kind)))
                        .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                        .child(
                            div()
                                .text_size(design::ui_px(11.0))
                                .text_color(muted)
                                .child(kind_label(kind)),
                        )
                })
        }
    }
}

/// The open palette: its state, the focus to restore on close, and the
/// file name query (trimmed) with its pending search.
pub(super) struct OpenPalette {
    state: Entity<CommandState>,
    restore: Option<FocusHandle>,
    query: String,
    search: Option<Task<()>>,
}

impl OpenPalette {
    /// The trimmed query the file section answers.
    pub(super) fn query(&self) -> &str {
        &self.query
    }
}

impl WorkspacesView {
    /// Opens the palette, or closes it when open.
    pub(super) fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        // The tour only shows it and keeps the keyboard.
        if self.tour.step().is_none() {
            let focus = state.downgrade();
            window.on_next_frame(move |window, cx| {
                let _ = focus.update(cx, |state, cx| state.focus(window, cx));
            });
        }
        self.palette = Some(OpenPalette {
            state,
            restore: window.focused(cx),
            query: String::new(),
            search: None,
        });
        cx.notify();
    }

    pub(super) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(palette) = self.palette.take() {
            if let Some(focus) = palette.restore {
                window.focus(&focus, cx);
            }
            cx.notify();
        }
    }

    /// The query changed: once typing settles, search the shown workspace's
    /// file names (legacy debounce); an empty query lists recent files.
    fn palette_query(&mut self, query: &str, cx: &mut Context<Self>) {
        let super::Screen::Workspace { folder, .. } = &self.snapshot.screen else {
            return;
        };
        let Some(palette) = self.palette.as_mut() else {
            return;
        };
        let query = query.trim().to_owned();
        if palette.query == query {
            return;
        }
        palette.query = query.clone();
        palette.search = None;
        if !query.is_empty() {
            let folder = folder.clone();
            palette.search = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(SEARCH_DELAY).await;
                let _ = view.update(cx, |view, cx| {
                    view.request(super::worker::Request::PaletteFiles { folder, query }, cx);
                });
            }));
        }
        cx.notify();
    }

    /// Opens a workspace file from the palette (legacy `openWorkspaceFile`):
    /// the Canvas shows, and the Files panel already showing it, else a new
    /// one beside the focused panel.
    pub(super) fn open_palette_file(
        &mut self,
        folder: &DesktopWorkspace,
        path: FilePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_recent.record(path.clone());
        self.show_canvas(folder, cx);
        if let Some((shown, canvas)) = &self.canvas
            && shown == folder
        {
            canvas.update(cx, |canvas, cx| {
                canvas.open_file_panel(path, None, None, window, cx);
            });
        }
    }

    /// The palette over the window, or `None` while closed.
    pub(super) fn palette_overlay(
        &self,
        sections: Vec<(&'static str, Vec<Entry>)>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let palette = self.palette.as_ref()?;
        let theme = cx.cate().app.clone();
        let query = (!palette.query.is_empty()).then_some(palette.query.as_str());
        let searching =
            palette.search.is_some() && !sections.iter().any(|(label, _)| *label == "Files");
        let workspace = matches!(self.snapshot.screen, super::Screen::Workspace { .. });
        let mut command = Palette::new(&palette.state)
            .placeholder(if workspace {
                "Search commands, workspaces, panels and files"
            } else {
                "Search commands and workspaces"
            })
            .bordered(false)
            // Legacy `bg-row-selected`: a neutral overlay and no ring.
            .framed_search(theme.surface[2], theme.border_subtle, theme.border_strong)
            .selected_colors(
                theme.text_primary.opacity(0.07),
                gpui_kit::transparent_black(),
            )
            .max_h(design::ui_px(440.0))
            .empty(move |_, _, _| {
                div()
                    .py_5()
                    .w_full()
                    .flex()
                    .justify_center()
                    .text_size(design::ui_px(design::metrics::TEXT_MD))
                    .child(if searching {
                        "Searching…"
                    } else {
                        "No results"
                    })
            });
        for (label, entries) in &sections {
            command = command.group(
                CommandGroup::new().label(*label).items(
                    entries
                        .iter()
                        .map(|entry| item(entry, query, &self.snapshot.history, cx)),
                ),
            );
        }
        let sections = Rc::new(sections);
        let entity = cx.entity().downgrade();
        let confirm = entity.clone();
        command = command.on_confirm(move |index, window, cx| {
            let Some(entry) = sections
                .get(index.section)
                .and_then(|(_, entries)| entries.get(index.row))
                .cloned()
            else {
                return;
            };
            let _ = confirm.update(cx, |view, cx| {
                view.close_palette(window, cx);
                // A command ran through its action (`command_action`). One of a
                // panel needs the focus that the panel only has again now.
                let ran = match &entry {
                    Entry::Command(command) => !matches!(command, ShellCommand::Panel { .. }),
                    _ => false,
                };
                if !ran {
                    view.run_palette_entry(entry, window, cx);
                }
            });
        });
        let searched = entity.clone();
        command = command.on_query(move |query, _, cx| {
            let _ = searched.update(cx, |view, cx| view.palette_query(query, cx));
        });
        let close = entity.clone();
        let hint = |keys: &[&'static str], label: &'static str| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children(keys.iter().map(|key| design::kbd(*key, cx))),
                )
                .child(label)
        };
        Some(
            div()
                .id("command-palette")
                .absolute()
                .inset_0()
                .occlude()
                .bg(design::backdrop())
                .flex()
                .flex_col()
                .items_center()
                .on_mouse_down(gpui_kit::MouseButton::Left, {
                    let close = close.clone();
                    move |_, window, cx| {
                        let _ = close.update(cx, |view, cx| view.close_palette(window, cx));
                    }
                })
                // Escape closes at once, even with a query (legacy behavior).
                .capture_action(move |_: &Cancel, window, cx| {
                    let _ = close.update(cx, |view, cx| view.close_palette(window, cx));
                    cx.stop_propagation();
                })
                .child(div().flex_none().h(relative(design::metrics::DIALOG_TOP)))
                .child(
                    div()
                        .id("command-palette-card")
                        .role(gpui_kit::Role::Dialog)
                        .aria_label("Command palette")
                        .relative()
                        .children(self.tour.track_palette())
                        .w(design::ui_px(600.0))
                        .max_w(relative(0.92))
                        .max_h(relative(0.76))
                        .flex()
                        .flex_col()
                        .rounded(design::ui_px(design::metrics::RADIUS_DIALOG))
                        .border(crate::native_ui::design::HAIRLINE)
                        .border_color(design::dialog_border())
                        .bg(theme.surface[1])
                        // Legacy `CARD_SURFACE`.
                        .shadow(vec![BoxShadow {
                            color: gpui_kit::hsla(0.0, 0.0, 0.0, 0.8),
                            offset: gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(16.0)),
                            blur_radius: gpui_kit::px(48.0),
                            spread_radius: gpui_kit::px(-16.0),
                            inset: false,
                        }])
                        .overflow_hidden()
                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation()
                        })
                        .child(div().p_1p5().child(command))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_4()
                                .py_1p5()
                                .border_t(crate::native_ui::design::HAIRLINE)
                                .border_color(gpui_kit::hsla(0.0, 0.0, 1.0, 0.07))
                                .bg(gpui_kit::hsla(0.0, 0.0, 1.0, 0.025))
                                .text_size(design::ui_px(11.5))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(theme.text_muted)
                                .child(hint(&["↑", "↓"], "Navigate"))
                                .child(hint(&["Enter"], "Run"))
                                .child(hint(&["Esc"], "Close")),
                        )
                        .map(|card| match self.tour.step() {
                            Some(_) => card.into_any_element(),
                            None => design::dialog("command-palette-card", card).into_any_element(),
                        }),
                )
                // Legacy fades the backdrop and card in.
                .with_animation(
                    "command-palette-in",
                    Animation::new(Duration::from_millis(150))
                        .with_easing(cubic_bezier(0.2, 0.8, 0.2, 1.0)),
                    |overlay, done| overlay.opacity(done),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn local(path: &str) -> DesktopWorkspace {
        DesktopWorkspace::Local(PathBuf::from(path))
    }

    #[test]
    fn the_palette_offers_each_type_that_runs_in_a_checkout_once_two_are_ready() {
        use cate_model::{Worktree, WorktreeId, WorktreeStatus};
        let folder = local("/w/repo");
        let mut document = Document::default();
        let rows = |document: &Document| -> Vec<(PanelKind, Option<WorktreeId>, String)> {
            sections(
                Views::default(),
                &folder,
                &[],
                Some(document),
                &Checkouts::default(),
            )[0]
            .1
            .iter()
            .filter_map(|entry| match entry {
                Entry::NewPanel {
                    kind,
                    worktree,
                    label,
                } => Some((*kind, worktree.clone(), label.clone())),
                _ => None,
            })
            .collect()
        };
        assert!(rows(&document).is_empty());
        let feature = WorktreeId::new("feature").unwrap();
        document.worktrees.insert(
            feature.clone(),
            Worktree {
                path: "/w/repo-feature".into(),
                color: "blue".into(),
                label: Some("feature".into()),
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        );
        let expected: Vec<_> = [
            (PanelKind::Editor, "New Files Panel"),
            (PanelKind::Terminal, "New Terminal"),
            (PanelKind::Review, "New Review"),
        ]
        .into_iter()
        .flat_map(|(kind, title)| {
            [
                (kind, None, format!("{title} in repo (primary)")),
                (kind, Some(feature.clone()), format!("{title} in feature")),
            ]
        })
        .collect();
        assert_eq!(rows(&document), expected);
    }

    #[test]
    fn sections_list_available_commands_then_workspaces_with_the_current_first() {
        let current = local("/w/b");
        let listed = [local("/w/a"), local("/w/b")];
        let sections = sections(
            Views {
                claims: cate_model::EDITOR_DEFINITION.claims,
                ..Views::default()
            },
            &current,
            &listed,
            None,
            &Checkouts::default(),
        );
        let labels: Vec<_> = sections.iter().map(|(label, _)| *label).collect();
        assert_eq!(labels, ["Commands", "Workspaces"]);
        let commands = &sections[0].1;
        assert!(commands.contains(&Entry::Command(ShellCommand::Canvas(
            CanvasCommand::Claimed(PanelClaim::ToggleSearch)
        ))));
        // File > New, in legacy creation order.
        assert_eq!(
            commands[..3],
            [
                Entry::Command(ShellCommand::Canvas(CanvasCommand::NewFilesPanel)),
                Entry::Command(ShellCommand::Canvas(CanvasCommand::NewTerminal)),
                Entry::Command(ShellCommand::Canvas(CanvasCommand::NewBrowser)),
            ]
        );
        assert!(!commands.contains(&Entry::Command(ShellCommand::OpenRepository)));
        assert!(commands.contains(&Entry::Command(ShellCommand::Canvas(
            CanvasCommand::OpenSkillsMenu
        ))));
        assert!(!commands.iter().any(|entry| matches!(
            entry,
            Entry::Command(command) if command.title().starts_with("Settings:")
        )));
        assert_eq!(
            sections[1].1,
            [
                Entry::Workspace {
                    workspace: local("/w/b"),
                    current: true
                },
                Entry::Workspace {
                    workspace: local("/w/a"),
                    current: false
                },
            ]
        );
    }

    #[test]
    fn the_welcome_palette_lists_ways_in_then_open_and_recent_workspaces() {
        let sections = welcome_sections(&[local("/w/a"), local("/w/b")]);
        assert_eq!(
            sections[0].1,
            [
                Entry::Command(ShellCommand::OpenFolder),
                Entry::Command(ShellCommand::ConnectComputer),
                Entry::Command(ShellCommand::Settings),
            ]
        );
        assert_eq!(
            sections[1].1,
            [
                Entry::Workspace {
                    workspace: local("/w/a"),
                    current: false
                },
                Entry::Workspace {
                    workspace: local("/w/b"),
                    current: false
                },
            ]
        );
        assert_eq!(welcome_sections(&[]).len(), 1);
    }

    fn file(path: &str) -> FilePath {
        FilePath::Utf8(path.into())
    }

    #[test]
    fn recent_files_follow_opened_editors_newest_first_per_workspace() {
        let workspace = local("/w/a");
        let mut recent = RecentFiles::default();
        recent.observe(&workspace, None);
        recent.record(file("src/a.rs"));
        recent.record(file("src/b.rs"));
        recent.record(file("src/a.rs"));
        for index in 0..20 {
            recent.record(file(&format!("f{index}.rs")));
        }
        let entries = recent.entries(&workspace);
        assert_eq!(entries.len(), RECENT_FILES);
        assert_eq!(
            entries[0],
            Entry::File {
                path: file("f19.rs"),
                name: "f19.rs".into()
            }
        );
        // Another workspace lists none and starts a fresh list.
        assert!(recent.entries(&local("/w/b")).is_empty());
        recent.observe(&local("/w/b"), None);
        assert!(recent.entries(&workspace).is_empty());
    }

    #[test]
    fn the_file_section_lists_recent_files_without_a_query_and_hits_for_this_query() {
        let workspace = local("/w/a");
        let mut recent = RecentFiles::default();
        recent.observe(&workspace, None);
        assert_eq!(file_section("", &workspace, &recent, None), None);
        recent.record(file("docs/readme.md"));
        let (label, entries) = file_section("", &workspace, &recent, None).unwrap();
        assert_eq!(label, "Recent Files");
        assert_eq!(
            entries,
            [Entry::File {
                path: file("docs/readme.md"),
                name: "readme.md".into()
            }]
        );
        let hits = FileHits {
            query: "main".into(),
            paths: vec![file("src/main.rs")],
        };
        // Hits for an older query wait for this one's search.
        assert_eq!(file_section("mai", &workspace, &recent, Some(&hits)), None);
        let (label, entries) = file_section("main", &workspace, &recent, Some(&hits)).unwrap();
        assert_eq!(label, "Files");
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn command_rows_dispatch_the_action_their_shortcut_is_bound_to() {
        use super::super::app_menu::RunCommand;
        let cases: [(ShellCommand, Box<dyn gpui_kit::Action>); 3] = [
            (ShellCommand::ToggleSidebar, Box::new(ToggleSidebar)),
            (ShellCommand::Settings, Box::new(OpenSettings)),
            (
                ShellCommand::OpenFolder,
                Box::new(RunCommand(ShellCommand::OpenFolder)),
            ),
        ];
        for (command, expected) in cases {
            assert!(command_action(command).partial_eq(expected.as_ref()));
        }
    }

    #[test]
    fn the_native_keymap_resolves_one_shell_action_and_ignores_an_unbound_key() {
        use gpui_kit::{KeyContext, Keymap, Keystroke};

        let keymap = Keymap::new(shell_key_bindings().into());
        let context = [KeyContext::parse("Workspace").unwrap()];
        let chord = [Keystroke::parse("cmd-k").unwrap()];
        let (bindings, pending) = keymap.bindings_for_input(&chord, &context);
        assert!(!pending);
        assert_eq!(bindings.len(), 1);
        assert!(bindings[0].action().partial_eq(&ToggleCommandPalette));

        let unbound = [Keystroke::parse("cmd-j").unwrap()];
        let (bindings, pending) = keymap.bindings_for_input(&unbound, &context);
        assert!(!pending);
        assert!(bindings.is_empty());
    }

    #[test]
    fn canvas_commands_only_appear_when_a_workspace_is_selected() {
        let welcome = welcome_sections(&[local("/w/a")]);
        let expected = Entry::Command(ShellCommand::Canvas(CanvasCommand::NewTerminal));
        assert!(
            welcome
                .iter()
                .flat_map(|(_, entries)| entries)
                .all(|entry| { !matches!(entry, Entry::Command(ShellCommand::Canvas(_))) })
        );

        let workspace = sections(
            Views::default(),
            &local("/w/a"),
            &[],
            None,
            &Checkouts::default(),
        );
        assert!(
            workspace
                .iter()
                .flat_map(|(_, entries)| entries)
                .any(|entry| entry == &expected)
        );
    }

    #[test]
    fn a_fixture_palette_alias_dispatches_the_same_native_action_without_a_second_menu_item() {
        use gpui_kit::{KeyContext, Keymap, Keystroke, MenuItem};

        let mut keymap = Keymap::new(shell_key_bindings().into());
        // The legacy menu-model test opts this alias in through its fixture.
        keymap.add_bindings([KeyBinding::new("cmd-p", ToggleCommandPalette, None)]);
        let context = [KeyContext::parse("Workspace").unwrap()];
        for key in ["cmd-k", "cmd-p"] {
            let stroke = [Keystroke::parse(key).unwrap()];
            let (bindings, pending) = keymap.bindings_for_input(&stroke, &context);
            assert!(!pending, "{key}");
            assert_eq!(bindings.len(), 1, "{key}");
            assert!(bindings[0].action().partial_eq(&ToggleCommandPalette));
        }

        let view = crate::native_ui::app_menu::menus()
            .into_iter()
            .find(|menu| menu.name.as_ref() == "View")
            .unwrap();
        let palette_labels: Vec<_> = view
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, action, .. }
                    if action.partial_eq(&ToggleCommandPalette) =>
                {
                    Some(name.as_ref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(palette_labels, ["Command Palette"]);
    }

    #[test]
    fn the_palette_offers_every_menu_bar_command_and_panel_commands_of_open_types() {
        use cate_model::{Canvas, CanvasId, Panel};
        let canvas = CanvasId::new("canvas").unwrap();
        let mut document = Document::default();
        document.canvases.insert(canvas.clone(), Canvas::default());
        let browser = |kind| Panel {
            kind,
            title: String::new(),
            canvas: None,
            fields: Default::default(),
            worktree: None,
        };
        let views = Views {
            unchangeable: false,
            repository: true,
            panel: [true; PANEL_ACTION_COUNT],
            claims: cate_model::EDITOR_DEFINITION.claims,
            canvas_shown: true,
        };
        let commands = |document: &Document| -> Vec<ShellCommand> {
            sections(
                views,
                &local("/w/a"),
                &[],
                Some(document),
                &Checkouts::default(),
            )[0]
            .1
            .iter()
            .filter_map(|entry| match entry {
                Entry::Command(command) => Some(*command),
                _ => None,
            })
            .collect()
        };
        let listed = commands(&document);
        let mut menu = Vec::new();
        fn walk(items: &[gpui_kit::MenuItem], out: &mut Vec<ShellCommand>) {
            for item in items {
                match item {
                    gpui_kit::MenuItem::Action { action, .. } => {
                        out.extend(ShellCommand::from_menu_action(action.as_ref()))
                    }
                    gpui_kit::MenuItem::Submenu(menu) => walk(&menu.items, out),
                    _ => {}
                }
            }
        }
        for bar in super::super::app_menu::menus() {
            walk(&bar.items, &mut menu);
        }
        for command in menu {
            if matches!(command, ShellCommand::ConnectComputer) {
                continue;
            }
            assert!(
                listed.contains(&command),
                "{command:?} is in the menu bar only"
            );
        }
        for (command, title) in [
            (ShellCommand::App(AppCommand::NewWindow), "New Window"),
            (
                ShellCommand::App(AppCommand::CheckForUpdates),
                "Check for Updates…",
            ),
            (
                ShellCommand::Canvas(CanvasCommand::Panel(PanelAction::Rename)),
                "Rename Panel",
            ),
            (
                ShellCommand::Canvas(CanvasCommand::Action(
                    cate_model::interaction::CanvasAction::AutoLayout,
                )),
                "Auto Layout Canvas",
            ),
        ] {
            assert!(listed.contains(&command));
            assert_eq!(command.title(), title);
        }
        assert!(
            command_action(ShellCommand::App(AppCommand::NewWindow))
                .partial_eq(&super::super::app_menu::NewWindow)
        );
        // A Browser panel brings the Browser's commands.
        assert!(
            !listed
                .iter()
                .any(|command| matches!(command, ShellCommand::Panel { .. }))
        );
        document
            .panels
            .insert(PanelId::new("docs").unwrap(), browser(PanelKind::Browser));
        let reload = ShellCommand::Panel {
            definition: 0,
            command: 0,
        };
        assert!(commands(&document).contains(&reload));
        assert_eq!(reload.title(), "Browser: Reload");
        assert!(command_action(reload).partial_eq(&super::super::browser_tabs::ReloadPage));
        // Without a canvas there are no canvas actions.
        document.canvases.clear();
        assert!(
            !commands(&document)
                .iter()
                .any(|command| matches!(command, ShellCommand::Canvas(CanvasCommand::Action(_))))
        );
    }

    #[test]
    fn the_workspace_palette_offers_show_tutorial_over_a_canvas() {
        let current = local("/w/a");
        let offered = |canvas_shown| {
            let views = Views {
                canvas_shown,
                ..Views::default()
            };
            let sections = sections(views, &current, &[], None, &Checkouts::default());
            let command = Entry::Command(ShellCommand::ShowTutorial);
            sections[0].1.contains(&command)
        };
        // It points at a canvas.
        assert!(offered(true));
        assert!(!offered(false));
        assert_eq!(ShellCommand::ShowTutorial.title(), "Show Tutorial");
        assert!(command_action(ShellCommand::ShowTutorial).partial_eq(
            &super::super::app_menu::RunCommand(ShellCommand::ShowTutorial)
        ));
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_palette.rs"]
mod phase2_desktop_app;
