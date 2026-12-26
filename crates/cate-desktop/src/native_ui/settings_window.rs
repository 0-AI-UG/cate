//! The settings window (Electron `SettingsWindow`): a navigation beside one
//! scrolling column of pages in two sections, named by what they change: the
//! workspaces' pages, then this person's own.

use super::{
    WorkspacesView, agent_settings, bind_button_action, cli_settings,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{TEXT_LG, TEXT_MD, TEXT_XS},
        ui_px,
    },
    github_account, shortcuts, skill_sources,
    skill_sources::SkillSourcesIntent,
    worker::{Request, Screen},
    workspace_power,
    workspace_power::PowerIntent,
    workspace_settings,
    workspace_settings::{SettingsViewer, WorkspaceSettingsIntent},
    workspace_share::ShareIntent,
};
use cate_desktop::DesktopWorkspace;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window,
    base::StyledExt,
    component::{
        Selectable, Sizable,
        button::{Button, ButtonVariants},
        input::Input,
    },
    div,
    prelude::*,
};

/// A page of the settings window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SettingsPage {
    Agents,
    Skills,
    SourceControl,
    Tools,
    Sharing,
    Availability,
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

/// The workspace the pages of a computer read and change. The one place where
/// that source is chosen.
pub(super) fn source(screen: &Screen) -> Option<&DesktopWorkspace> {
    match screen {
        Screen::Workspace { folder, .. } => Some(folder),
        _ => None,
    }
}

fn place(folder: Option<&DesktopWorkspace>) -> &'static str {
    match folder {
        Some(DesktopWorkspace::Local(_)) | None => "this computer",
        Some(_) => "the computer",
    }
}

impl SettingsPage {
    pub(super) const ALL: [Self; 10] = [
        Self::Agents,
        Self::Skills,
        Self::SourceControl,
        Self::Tools,
        Self::Sharing,
        Self::Availability,
        Self::General,
        Self::Appearance,
        Self::Input,
        Self::Advanced,
    ];

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Skills => "Skills",
            Self::SourceControl => "Source control",
            Self::Tools => "Tools",
            Self::Sharing => "Sharing",
            Self::Availability => "Availability",
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Input => "Input",
            Self::Advanced => "Advanced",
        }
    }

    fn glyph(self) -> Glyph {
        match self {
            Self::Agents => Glyph::Bot,
            Self::Skills => Glyph::Sparkles,
            Self::SourceControl => Glyph::GitBranch,
            Self::Tools => Glyph::Wrench,
            Self::Sharing => Glyph::ShareOut,
            Self::Availability => Glyph::Server,
            Self::General => Glyph::Settings2,
            Self::Appearance => Glyph::Palette,
            Self::Input => Glyph::Keyboard,
            Self::Advanced => Glyph::SlidersHorizontal,
        }
    }

    pub(super) fn section(self) -> Section {
        match self {
            Self::Agents
            | Self::Skills
            | Self::SourceControl
            | Self::Tools
            | Self::Sharing
            | Self::Availability => Section::Workspaces,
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
                "command-line control",
                "permissions",
                "allow control",
                "install cate cli skill",
            ],
            Self::Skills => &["skills", "skill sources", "repositories", "git"],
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
            Self::Availability => &["availability", "power", "stop", "sleep", "awake"],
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

/// The pages listed for `query`, in order; the workspaces' ones only with a
/// workspace to read them from.
pub(super) fn listed(query: &str, workspace: bool) -> Vec<SettingsPage> {
    SettingsPage::ALL
        .into_iter()
        .filter(|page| workspace || page.section() == Section::Personal)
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
    /// Opens the settings window on `page`; a workspace's page needs one.
    pub(super) fn open_settings(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        if page.section() == Section::Workspaces && self.workspace_on_canvas().is_none() {
            return;
        }
        self.palette = None;
        self.whats_new_open = false;
        self.show_settings(Some(page), cx);
    }

    /// Shows the settings window with `page` at the top, or closes it.
    pub(super) fn show_settings(&mut self, page: Option<SettingsPage>, cx: &mut Context<Self>) {
        if page.is_none() {
            self.settings_search = None;
        }
        self.settings_page = page;
        self.settings_scrolled = false;
        cx.notify();
    }

    /// The page the Settings shortcut shows: the one asked for last, else the
    /// first.
    pub(super) fn first_settings_page(&self) -> SettingsPage {
        self.settings_page
            .unwrap_or_else(|| listed("", self.workspace_on_canvas().is_some())[0])
    }

    /// Keeps the runtime observed for what the pages show while the window is
    /// open, and lets it go afterwards.
    pub(super) fn observe_settings(&mut self, cx: &mut Context<Self>) {
        let wanted = self
            .settings_page
            .and_then(|_| source(&self.snapshot.screen).cloned());
        if wanted == self.settings_observed {
            return;
        }
        let before = std::mem::replace(&mut self.settings_observed, wanted.clone());
        for (folder, shown) in [(before, false), (wanted, true)] {
            let Some(folder) = folder else { continue };
            for viewer in [
                SettingsViewer::Browser,
                SettingsViewer::Cli,
                SettingsViewer::Terminal,
            ] {
                self.request(
                    Request::WorkspaceSettings {
                        folder: folder.clone(),
                        intent: WorkspaceSettingsIntent::Show(viewer, shown),
                    },
                    cx,
                );
            }
            self.request(
                Request::Power {
                    folder: folder.clone(),
                    intent: PowerIntent::Show(shown),
                },
                cx,
            );
            self.request(
                Request::SkillSources {
                    folder,
                    intent: SkillSourcesIntent::Show(shown),
                },
                cx,
            );
        }
    }

    /// The body of every page that can show now.
    pub(super) fn settings_bodies(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(SettingsPage, AnyElement)> {
        let open = self.settings_page.is_some();
        let mut bodies = Vec::new();
        if let Screen::Workspace {
            folder,
            share,
            presence,
            runtime_stop,
            power,
            workspace_settings,
            github,
            skills,
            ..
        } = &self.snapshot.screen
        {
            // Asked also while closed, so that typed text is let go.
            let skill_sources = skill_sources::render(
                &mut self.skill_source_inputs,
                &skills.sources,
                folder,
                window,
                cx,
            );
            agent_settings::watch(self, open, folder);
            github_account::watch(self, github, open, folder);
            if !open {
                return bodies;
            }
            let presence = presence
                .as_ref()
                .filter(|_| self.snapshot.ssh_prompt.is_none());
            let agents = div()
                .flex()
                .flex_col()
                .child(agent_settings::render(&self.snapshot.agents, folder, cx))
                .child(cli_settings::render(workspace_settings, folder, cx))
                .into_any_element();
            bodies.push((SettingsPage::Agents, agents));
            if let Some(body) = skill_sources {
                bodies.push((SettingsPage::Skills, body));
            }
            bodies.push((
                SettingsPage::SourceControl,
                github_account::render(github, folder, cx),
            ));
            let tools = workspace_settings::render_tools(
                workspace_settings,
                folder,
                &mut self.workspace_settings_inputs,
                window,
                cx,
            );
            bodies.push((SettingsPage::Tools, tools));
            bodies.push((SettingsPage::Sharing, sharing(folder, share.open, cx)));
            if power.open {
                let body = workspace_power::render(
                    power,
                    folder,
                    &self.snapshot.history.name(folder),
                    presence.map(|presence| &**presence),
                    runtime_stop.as_deref(),
                    cx,
                );
                bodies.push((SettingsPage::Availability, body));
            }
        }
        if !open {
            return bodies;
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

    /// The settings window over the shown screen.
    pub(super) fn settings_overlay(
        &self,
        folder: Option<&DesktopWorkspace>,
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
        let shown = listed(&query, folder.is_some());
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
        let place = place(folder);
        let mut navigation = div()
            .id("settings-navigation")
            .size_full()
            .overflow_y_scroll()
            .px_2()
            .pt_3()
            .pb_3()
            .children(self.settings_search.as_ref().map(|search| {
                div().px_1().pb_1().child(
                    Input::new(search)
                        .small()
                        .prefix(design::icon(Glyph::Search).size(ui_px(14.0)))
                        .aria_label("Search settings"),
                )
            }));
        for block in &blocks {
            navigation = navigation.child(match *block {
                Block::Heading(section) => div()
                    .h(ui_px(28.0))
                    .px_2()
                    .mt_2()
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
                            .ghost()
                            .small()
                            .w_full()
                            .icon(design::icon(entry.glyph()).size(ui_px(15.0)))
                            .label(entry.title())
                            .child(div().flex_1())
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
                    .mt_4()
                    .px_1()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(ui_px(TEXT_LG))
                            .text_color(theme.text_primary)
                            .font_semibold()
                            .child(section.title()),
                    )
                    .child(
                        design::read_text(
                            SharedString::from(format!("settings-section-{section:?}")),
                            section.description(place),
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
                        .mt_5()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .px_1()
                                .text_size(ui_px(TEXT_MD))
                                .text_color(theme.text_secondary)
                                .child(entry.title()),
                        )
                        .child(design::card(cx).child(body.unwrap_or_else(|| {
                            div()
                                .py_3()
                                .text_size(ui_px(TEXT_MD))
                                .text_color(theme.text_muted)
                                .child("Waiting for the workspace…")
                                .into_any_element()
                        })))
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

/// The Sharing page: who can connect is chosen in the share dialog.
fn sharing(folder: &DesktopWorkspace, open: bool, cx: &Context<WorkspacesView>) -> AnyElement {
    let folder = folder.clone();
    div()
        .child(design::setting_row(
            "Who can connect",
            Some("Choose who can connect, pair a device and see your devices.".into()),
            bind_button_action(
                Button::new("settings-share").small().label("Share…"),
                cx,
                move |view, _, cx| {
                    view.show_settings(None, cx);
                    if !open {
                        view.request(
                            Request::Share {
                                folder: folder.clone(),
                                intent: ShareIntent::Toggle,
                            },
                            cx,
                        );
                    }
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
    fn the_workspaces_pages_come_first_and_need_a_workspace() {
        assert_eq!(listed("", true), SettingsPage::ALL);
        assert_eq!(
            listed("", false),
            [Page::General, Page::Appearance, Page::Input, Page::Advanced]
        );
        let titles: Vec<_> = SettingsPage::ALL.map(SettingsPage::title).into();
        assert_eq!(
            titles,
            [
                "Agents",
                "Skills",
                "Source control",
                "Tools",
                "Sharing",
                "Availability",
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
        let blocks = column(&listed("", true));
        assert_eq!(blocks[0], Block::Heading(Section::Workspaces));
        assert_eq!(anchor(&blocks, Page::Agents), Some(0));
        assert_eq!(anchor(&blocks, Page::Skills), Some(2));
        let personal = blocks
            .iter()
            .position(|block| *block == Block::Heading(Section::Personal))
            .unwrap();
        assert_eq!(anchor(&blocks, Page::General), Some(personal));
        assert_eq!(anchor(&blocks, Page::Appearance), Some(personal + 2));
        assert_eq!(page_at(&blocks, personal), Some(Page::General));
        assert_eq!(anchor(&column(&listed("proxy", true)), Page::General), None);
    }
}
