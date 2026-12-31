//! The settings window (Electron `SettingsWindow`): a navigation beside one
//! scrolling column of pages in two sections, named by what they change: the
//! workspaces' pages, then this person's own.

use super::{
    WorkspacesView, agent_settings,
    agent_spawn::AgentSpawnScreen,
    bind_button_action, cli_settings,
    computer_settings::{ComputerIntent, ComputerScreen},
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{TEXT_MD, TEXT_XS},
        ui_px,
    },
    github_account, shortcuts,
    worker::{Request, Screen},
    workspace_settings,
    workspace_share::ShareIntent,
};
use cate_client::{ComputerState, ListedComputer, THIS_COMPUTER};
use cate_desktop::DesktopWorkspace;
use cate_protocol::{
    runtime_rpc::DirectNetworkMode,
    terminal_rpc::{AgentInstallation, AgentSetup},
};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window,
    base::StyledExt,
    component::{
        Selectable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::Input,
    },
    div,
    prelude::*,
};

/// A page of the settings window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SettingsPage {
    Agents,
    SourceControl,
    Tools,
    Sharing,
    General,
    Appearance,
    Input,
    Advanced,
}

/// Opens the settings window on a page from anywhere in the workspace window:
/// a canvas or panel dispatches
/// `window.dispatch_action(Box::new(OpenSettingsPage(SettingsPage::Agents)), cx)`.
#[derive(Clone, Copy, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = cate_shell, no_json)]
pub(super) struct OpenSettingsPage(pub SettingsPage);

/// The window's sections, in order: the workspaces' (agents live there) first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Section {
    Workspaces,
    Personal,
}

impl Section {
    pub(super) const ALL: [Self; 2] = [Self::Workspaces, Self::Personal];

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Workspaces => "Workspaces",
            Self::Personal => "Personal",
        }
    }

    /// `place` is the computer whose workspaces the first section changes.
    pub(super) fn description(self, place: &str) -> String {
        match self {
            Self::Workspaces => {
                format!("How agents, tools and sharing work in every workspace on {place}.")
            }
            Self::Personal => "How Cate looks and responds to you.".to_owned(),
        }
    }

    fn glyph(self) -> Glyph {
        match self {
            Self::Workspaces => Glyph::FolderOpen,
            Self::Personal => Glyph::User,
        }
    }
}

/// The heading of the computer's section: with several computers it says which.
fn computer_title(computers: &[ListedComputer], key: &str) -> String {
    if computers.len() < 2 {
        return "Workspaces".to_owned();
    }
    format!("Workspaces on {}", place(computers, key))
}

/// The computer as a sentence names it.
fn place(computers: &[ListedComputer], key: &str) -> String {
    if key == THIS_COMPUTER {
        return "this computer".to_owned();
    }
    computers
        .iter()
        .find(|computer| computer.key == key)
        .map_or_else(
            || "the computer".to_owned(),
            |computer| computer.name.clone(),
        )
}

/// What a computer's pages show instead while it has not answered.
pub(super) fn not_connected(computer: Option<&ListedComputer>) -> Option<String> {
    let name = computer.map_or("The computer", |computer| computer.name.as_str());
    let why = match computer.and_then(|computer| computer.state.as_ref()) {
        Some(ComputerState::Connected) => return None,
        Some(ComputerState::Closed) => None,
        Some(ComputerState::Connecting) => return Some("Connecting".to_owned()),
        Some(ComputerState::Offline { error, .. }) => error.clone(),
        Some(ComputerState::Incompatible { version }) => {
            Some(format!("It runs another version of Cate ({version})."))
        }
        Some(ComputerState::Stopped) => Some("Cate is stopped there.".to_owned()),
        Some(ComputerState::Refused { message, .. }) => Some(message.clone()),
        None => None,
    };
    Some(match why {
        Some(why) => format!("{name} is not connected. {why}"),
        None => format!("{name} is not connected."),
    })
}

fn network_words(mode: Option<DirectNetworkMode>) -> Option<&'static str> {
    mode.map(|mode| match mode {
        DirectNetworkMode::Off => "Off",
        DirectNetworkMode::Direct { .. } => "Nearby",
        DirectNetworkMode::Connect => "Anywhere",
    })
}

impl SettingsPage {
    pub(super) const ALL: [Self; 8] = [
        Self::Agents,
        Self::SourceControl,
        Self::Tools,
        Self::Sharing,
        Self::General,
        Self::Appearance,
        Self::Input,
        Self::Advanced,
    ];

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::SourceControl => "Source control",
            Self::Tools => "Tools",
            Self::Sharing => "Sharing",
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Input => "Input",
            Self::Advanced => "Advanced",
        }
    }

    fn glyph(self) -> Glyph {
        match self {
            Self::Agents => Glyph::Bot,
            Self::SourceControl => Glyph::GitBranch,
            Self::Tools => Glyph::Wrench,
            Self::Sharing => Glyph::ShareOut,
            Self::General => Glyph::Settings2,
            Self::Appearance => Glyph::Palette,
            Self::Input => Glyph::Keyboard,
            Self::Advanced => Glyph::SlidersHorizontal,
        }
    }

    pub(super) fn section(self) -> Section {
        match self {
            Self::Agents | Self::SourceControl | Self::Tools | Self::Sharing => Section::Workspaces,
            Self::General | Self::Appearance | Self::Input | Self::Advanced => Section::Personal,
        }
    }

    /// Extra terms the search matches: the labels of the page's rows.
    pub(super) fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Agents => &[
                "agents",
                "providers",
                "hooks",
                "claude",
                "codex",
                "gemini",
                "cursor",
                "opencode",
                "cate cli",
                "agents can control cate",
                "permissions",
                "saved passwords",
            ],
            Self::SourceControl => &[
                "github",
                "source control providers",
                "account",
                "authentication",
                "login",
                "sign in",
                "gh cli",
                "pull requests",
            ],
            Self::Tools => &[
                "terminal shell",
                "default shell path",
                "zsh",
                "bash",
                "fish",
                "search engine",
                "web",
                "google",
                "duckduckgo",
                "bing",
                "brave",
            ],
            Self::Sharing => &[
                "who can connect",
                "share",
                "remote",
                "phone",
                "pair",
                "qr code",
                "devices",
                "network access",
                "nearby",
                "anywhere",
                "cate connect",
            ],
            Self::General => &["notifications", "alerts", "quit", "warn", "confirm"],
            Self::Appearance => &[
                "theme",
                "dark",
                "light",
                "system",
                "colors",
                "ui scale",
                "font",
                "size",
                "family",
                "monospace",
                "canvas wallpaper",
                "background",
                "canvas grid",
                "dots",
                "opacity",
            ],
            Self::Input => &[
                "open links",
                "ask each time",
                "in cate",
                "system browser",
                "snap to grid",
                "option as meta",
                "shortcuts",
                "keyboard",
                "keys",
                "bindings",
                "hotkeys",
            ],
            Self::Advanced => &["browser proxy", "http", "socks", "pac", "gpu rasterization"],
        }
    }

    /// Whether the search `query` (lowercase, trimmed) finds this page.
    pub(super) fn matches(self, query: &str) -> bool {
        query.is_empty()
            || self.title().to_lowercase().contains(query)
            || self
                .keywords()
                .iter()
                .any(|keyword| keyword.contains(query))
    }
}

/// The pages listed for `query`, in order.
pub(super) fn listed(query: &str) -> Vec<SettingsPage> {
    SettingsPage::ALL
        .into_iter()
        // The Input page also answers for the names of its shortcuts.
        .filter(|page| {
            page.matches(query) || (*page == SettingsPage::Input && shortcuts::titled(query))
        })
        .collect()
}

/// One child of the scrolling column.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Block {
    Heading(Section),
    Page(SettingsPage),
}

/// The column's children for the `pages` that show.
pub(super) fn column(pages: &[SettingsPage]) -> Vec<Block> {
    let mut blocks = Vec::new();
    for section in Section::ALL {
        let mut own = pages
            .iter()
            .filter(|page| page.section() == section)
            .peekable();
        if own.peek().is_some() {
            blocks.push(Block::Heading(section));
            blocks.extend(own.map(|page| Block::Page(*page)));
        }
    }
    blocks
}

/// Where the column scrolls to for `page`: a section's first page shows under
/// the section's heading.
pub(super) fn anchor(blocks: &[Block], page: SettingsPage) -> Option<usize> {
    let index = blocks
        .iter()
        .position(|block| *block == Block::Page(page))?;
    Some(match index.checked_sub(1).map(|before| blocks[before]) {
        Some(Block::Heading(_)) => index - 1,
        _ => index,
    })
}

/// The page the block at `index` of the column belongs to.
fn page_at(blocks: &[Block], index: usize) -> Option<SettingsPage> {
    blocks.iter().skip(index).find_map(|block| match block {
        Block::Page(page) => Some(*page),
        Block::Heading(_) => None,
    })
}

impl WorkspacesView {
    /// Opens the settings window on `page`.
    pub(super) fn open_settings(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        self.palette = None;
        self.whats_new_open = false;
        self.show_settings(Some(page), cx);
    }

    /// The agent settings of one computer.
    pub(super) fn open_settings_of(&mut self, key: &str, cx: &mut Context<Self>) {
        self.settings_computer = Some(key.to_owned());
        self.open_settings(SettingsPage::Agents, cx);
    }

    /// Shows the settings window with `page` at the top, or closes it.
    pub(super) fn show_settings(&mut self, page: Option<SettingsPage>, cx: &mut Context<Self>) {
        if page.is_none() {
            self.settings_search = None;
            self.settings_computer = None;
        }
        self.settings_page = page;
        self.settings_scrolled = false;
        cx.notify();
    }

    /// The page the Settings shortcut shows: the one asked for last, else the
    /// first.
    pub(super) fn first_settings_page(&self) -> SettingsPage {
        self.settings_page.unwrap_or(SettingsPage::Agents)
    }

    /// The computer whose pages show: the picked one, else the shown
    /// workspace's, else this one.
    fn settings_key(&self) -> String {
        self.settings_computer
            .clone()
            .unwrap_or_else(|| match &self.snapshot.screen {
                Screen::Workspace { folder, .. } => folder.computer_key(),
                _ => THIS_COMPUTER.to_owned(),
            })
    }

    fn computers(&self) -> Vec<ListedComputer> {
        self.snapshot
            .history
            .sidebar
            .iter()
            .map(|one| one.computer.clone())
            .collect()
    }

    /// The shown workspace when it is on the computer of the pages.
    fn settings_workspace(&self) -> Option<DesktopWorkspace> {
        match &self.snapshot.screen {
            Screen::Workspace { folder, .. } if folder.computer_key() == self.settings_key() => {
                Some(folder.clone())
            }
            _ => None,
        }
    }

    /// Keeps the computer of the pages observed while the window is open.
    pub(super) fn observe_settings(&mut self, cx: &mut Context<Self>) {
        let wanted = self.settings_page.map(|_| self.settings_key());
        if wanted == self.settings_observed {
            return;
        }
        self.settings_observed = wanted.clone();
        self.request(Request::Computer(ComputerIntent::Show(wanted)), cx);
    }

    /// The body of every page that can show now.
    pub(super) fn settings_bodies(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(SettingsPage, AnyElement)> {
        let open = self.settings_page.is_some();
        let mut bodies = Vec::new();
        let folder = self.settings_workspace();
        if let Screen::Workspace { folder: shown, .. } = &self.snapshot.screen {
            agent_settings::watch(self, open && folder.is_some(), shown);
        }
        if !open {
            return bodies;
        }
        let key = self.settings_key();
        let computers = self.computers();
        let computer = computers.iter().find(|computer| computer.key == key);
        let screen = self
            .snapshot
            .computer
            .clone()
            .filter(|screen| screen.key == key);
        let waiting = not_connected(computer);
        match screen.filter(|screen| waiting.is_none() && screen.settings.values().is_some()) {
            Some(screen) => {
                let agents = self.agents_page(&screen, folder.as_ref(), cx);
                bodies.push((SettingsPage::Agents, agents));
                bodies.push((
                    SettingsPage::SourceControl,
                    github_account::render(&screen.github, folder.as_ref(), cx),
                ));
                let tools = workspace_settings::render_tools(
                    &screen.settings,
                    &mut self.workspace_settings_inputs,
                    window,
                    cx,
                );
                bodies.push((SettingsPage::Tools, tools));
                let network = computer.and_then(|computer| computer.network);
                bodies.push((SettingsPage::Sharing, sharing(&key, network, cx)));
            }
            None => {
                for page in SettingsPage::ALL {
                    if page.section() == Section::Workspaces {
                        bodies.push((page, unanswered(&key, waiting.as_deref(), cx)));
                    }
                }
            }
        }
        bodies.push((SettingsPage::General, self.general_page(cx)));
        bodies.push((SettingsPage::Appearance, self.appearance_page(window, cx)));
        bodies.push((SettingsPage::Input, self.input_page(cx)));
        bodies.push((
            SettingsPage::Advanced,
            Self::advanced_page(&self.snapshot, &mut self.browser_settings_input, window, cx),
        ));
        bodies
    }

    /// The computer's agent CLIs, and what agents may do there.
    fn agents_page(
        &self,
        screen: &ComputerScreen,
        folder: Option<&DesktopWorkspace>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut agents = match folder {
            Some(_) => self.snapshot.agents.as_ref().clone(),
            None => AgentSpawnScreen::default(),
        };
        let installed = |setups: &Vec<AgentSetup>| {
            setups
                .iter()
                .filter(|setup| setup.installation != AgentInstallation::Missing)
                .map(|setup| setup.provider)
                .collect()
        };
        agents.agents = screen.agents.as_ref().map(installed);
        agents.setups = screen.agents.clone();
        agents.hooks = screen.settings.value("agentHookInjection").cloned();
        agents.hooks_changing |= screen.settings.saving();
        div()
            .flex()
            .flex_col()
            .child(agent_settings::render(
                &agents,
                &screen.key,
                &screen.setups,
                folder,
                self.agent_expanded,
                cx,
            ))
            .child(cli_settings::render(&screen.settings, cx))
            .into_any_element()
    }

    /// The settings window over the shown screen.
    pub(super) fn settings_overlay(
        &self,
        page: SettingsPage,
        mut bodies: Vec<(SettingsPage, AnyElement)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let query = self
            .settings_search
            .as_ref()
            .map(|search| search.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let shown = listed(&query);
        let blocks = column(&shown);
        if !self.settings_scrolled
            && let Some(index) = anchor(&blocks, page)
        {
            self.settings_scroll.scroll_to_top_of_item(index);
        }
        let active = if self.settings_scrolled {
            page_at(&blocks, self.settings_scroll.top_item()).unwrap_or(page)
        } else {
            page
        };
        let computers = self.computers();
        let key = self.settings_key();
        let several = computers.len() > 1;
        let mut navigation = div()
            .id("settings-navigation")
            .size_full()
            .overflow_y_scroll()
            .px_2()
            .pt_3()
            .pb_3()
            .children(self.settings_search.as_ref().map(|search| {
                // Legacy `SearchField`: 28 points, borderless, faintly filled.
                div().pt_1().pb_1().child(
                    div()
                        .h(ui_px(28.0))
                        .px_1()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .map(|field| match self.settings_search_focused {
                            true => field.bg(theme.text_primary.opacity(0.07)),
                            false => {
                                let under = theme.text_primary.opacity(0.05);
                                field.hover(move |field| field.bg(under))
                            }
                        })
                        .child(
                            Input::new(search)
                                .cleanable(true)
                                .small()
                                .appearance(false)
                                .text_size(ui_px(13.0))
                                .prefix(
                                    design::icon(Glyph::Search)
                                        .size(ui_px(14.0))
                                        .text_color(theme.text_muted),
                                )
                                .aria_label("Search settings"),
                        ),
                )
            }));
        for block in &blocks {
            navigation = navigation.child(match *block {
                // Legacy picks the computer in the nav's own heading.
                Block::Heading(section) if section == Section::Workspaces && several => div()
                    .mt_5()
                    .mb_1()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .child(
                        design::icon(section.glyph())
                            .size(ui_px(13.0))
                            .text_color(theme.text_secondary),
                    )
                    .child(computer_picker(&computers, &key, cx))
                    .into_any_element(),
                Block::Heading(section) => div()
                    .h(ui_px(28.0))
                    .px_2()
                    .mb_1()
                    // Legacy: room above every scope but the first.
                    .when(section != Section::Workspaces, |heading| heading.mt_5())
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ui_px(TEXT_MD))
                    .text_color(theme.text_muted)
                    .child(design::icon(section.glyph()).size(ui_px(13.0)))
                    .child(section.title())
                    .into_any_element(),
                Block::Page(entry) => div()
                    .mt_0p5()
                    .child(bind_button_action(
                        Button::new(SharedString::from(format!("settings-page-{entry:?}")))
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .foreground(theme.text_secondary)
                                    .hover(theme.hover)
                                    // The kit shows the page it is on in this.
                                    .active(theme.text_primary.opacity(0.07)),
                            )
                            .small()
                            .w_full()
                            .h(ui_px(30.0))
                            .px_2()
                            .group(SharedString::from(format!("settings-nav-{entry:?}")))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(ui_px(TEXT_MD))
                                    .font_medium()
                                    .when(entry == active, |row| row.text_color(theme.text_primary))
                                    .group_hover(
                                        SharedString::from(format!("settings-nav-{entry:?}")),
                                        |row| row.text_color(theme.text_primary),
                                    )
                                    .child(design::icon(entry.glyph()).size(ui_px(15.0)))
                                    .child(entry.title()),
                            )
                            .selected(entry == active)
                            .accessibility_label(entry.title()),
                        cx,
                        move |view, _, cx| view.show_settings(Some(entry), cx),
                    ))
                    .into_any_element(),
            });
        }
        if blocks.is_empty() {
            navigation = navigation.child(
                div()
                    .px_3()
                    .py_2()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("No matches"),
            );
        }
        let mut children: Vec<AnyElement> = Vec::new();
        for block in &blocks {
            let child = match *block {
                Block::Heading(section) => div()
                    .w_full()
                    .max_w(ui_px(860.0))
                    .mx_auto()
                    // As much room as above a page, under one that is there.
                    .map(|heading| match children.is_empty() {
                        true => heading.mt(ui_px(54.0)),
                        false => heading.mt_16(),
                    })
                    .px_1()
                    .pb_3()
                    .border_b(crate::native_ui::design::HAIRLINE)
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(ui_px(16.0))
                            .text_color(theme.text_primary)
                            .font_semibold()
                            .child(section.title()),
                    )
                    .child(
                        design::read_text(
                            SharedString::from(format!("settings-section-{section:?}")),
                            section.description(&place(&computers, &key)),
                        )
                        .mt_0p5()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted),
                    )
                    .into_any_element(),
                Block::Page(entry) => {
                    let body = bodies
                        .iter()
                        .position(|(of, _)| *of == entry)
                        .map(|index| bodies.swap_remove(index).1);
                    div()
                        .w_full()
                        .max_w(ui_px(860.0))
                        .mx_auto()
                        // Padding, not margin: a page scrolled to
                        // keeps its room under the header's fade.
                        .pt_7()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .px_1()
                                .mb_2()
                                .text_size(ui_px(14.0))
                                .text_color(theme.text_secondary)
                                .font_medium()
                                .child(entry.title()),
                        )
                        // Rows stand on a card with a line between them; the
                        // last one's line is cut off.
                        .child(
                            div()
                                .rounded(ui_px(12.0))
                                .border(crate::native_ui::design::HAIRLINE)
                                .border_color(theme.border_subtle)
                                .bg(theme.surface[1])
                                .py_2()
                                .overflow_hidden()
                                .child(div().px_3().overflow_hidden().child(
                                    div().mb(ui_px(-1.0)).child(body.unwrap_or_else(|| {
                                        div()
                                            .py_3()
                                            .text_size(ui_px(TEXT_MD))
                                            .text_color(theme.text_muted)
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(gpui_kit::component::spinner::Spinner::new())
                                            .child("Loading…")
                                            .into_any_element()
                                    })),
                                )),
                        )
                        .into_any_element()
                }
            };
            children.push(child);
        }
        if blocks.is_empty() {
            children.push(
                div()
                    .py_10()
                    .text_center()
                    .text_size(ui_px(TEXT_MD))
                    .text_color(theme.text_muted)
                    .child(design::read_text(
                        "settings-search-empty",
                        format!("No settings match “{query}”."),
                    ))
                    .into_any_element(),
            );
        }
        self.overlay_column(
            "settings-overlay",
            "Settings".into(),
            "Close Settings",
            |view, cx| view.show_settings(None, cx),
            navigation.into_any_element(),
            children,
            &self.settings_scroll,
            cx,
        )
    }
}

/// The section's heading when this device knows several computers.
fn computer_picker(
    computers: &[ListedComputer],
    key: &str,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    div()
        .flex()
        .child(design::select(
            "settings-computer",
            "Computer",
            computer_title(computers, key),
            key.to_owned(),
            computers
                .iter()
                .map(|computer| {
                    let title = computer_title(computers, &computer.key);
                    (computer.key.clone(), title.into())
                })
                .collect(),
            move |key, _, cx| {
                let _ = entity.update(cx, |view, cx| {
                    view.settings_computer = Some(key);
                    cx.notify();
                });
            },
        ))
        .into_any_element()
}

/// A page of a computer that has not answered: why, and what can be done.
pub(super) fn unanswered(key: &str, why: Option<&str>, cx: &Context<WorkspacesView>) -> AnyElement {
    let Some(why) = why else {
        return div()
            .py_3()
            .text_size(ui_px(TEXT_MD))
            .flex()
            .items_center()
            .gap_2()
            .child(gpui_kit::component::spinner::Spinner::new())
            .child("Loading…")
            .into_any_element();
    };
    let key = key.to_owned();
    div()
        .py_2()
        .flex()
        .items_center()
        .gap_4()
        .child(
            div()
                .flex_1()
                .text_size(ui_px(TEXT_XS))
                .child(why.to_owned()),
        )
        .when(why != "Connecting", |row| {
            row.child(bind_button_action(
                Button::new("settings-computer-retry")
                    .small()
                    .label("Retry"),
                cx,
                move |view, _, cx| view.request(Request::WakeComputer(key.clone()), cx),
            ))
        })
        .into_any_element()
}

/// The Sharing page: who can connect is chosen in the share dialog.
fn sharing(
    key: &str,
    network: Option<DirectNetworkMode>,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let key = key.to_owned();
    let label = match network_words(network) {
        Some(mode) => format!("Who can connect: {mode}"),
        None => "Who can connect".to_owned(),
    };
    div()
        .child(design::setting_row(
            label,
            Some("Choose who can connect, pair a device and see your devices.".into()),
            bind_button_action(
                Button::new("settings-share").small().label("Share…"),
                cx,
                move |view, _, cx| {
                    view.show_settings(None, cx);
                    view.request(
                        Request::Computer(ComputerIntent::Share {
                            key: Some(key.clone()),
                            intent: ShareIntent::Toggle,
                        }),
                        cx,
                    );
                },
            ),
            cx,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use SettingsPage as Page;

    #[test]
    fn the_computers_pages_come_first() {
        assert_eq!(listed(""), SettingsPage::ALL);
        let titles: Vec<_> = SettingsPage::ALL.map(SettingsPage::title).into();
        assert_eq!(
            titles,
            [
                "Agents",
                "Source control",
                "Tools",
                "Sharing",
                "General",
                "Appearance",
                "Input",
                "Advanced"
            ]
        );
        assert_eq!(
            Section::Workspaces.description("this computer"),
            "How agents, tools and sharing work in every workspace on this computer."
        );
    }

    #[test]
    fn a_sections_first_page_scrolls_to_its_heading() {
        let blocks = column(&listed(""));
        assert_eq!(blocks[0], Block::Heading(Section::Workspaces));
        assert_eq!(anchor(&blocks, Page::Agents), Some(0));
        assert_eq!(anchor(&blocks, Page::SourceControl), Some(2));
        let personal = blocks
            .iter()
            .position(|block| *block == Block::Heading(Section::Personal))
            .unwrap();
        assert_eq!(anchor(&blocks, Page::General), Some(personal));
        assert_eq!(anchor(&blocks, Page::Appearance), Some(personal + 2));
        assert_eq!(page_at(&blocks, personal), Some(Page::General));
        assert_eq!(anchor(&column(&listed("proxy")), Page::General), None);
    }
}
