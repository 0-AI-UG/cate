//! The application shell: window chrome, the left sidebar, the workspace
//! header and notices, the settings overlay, dialogs and the welcome screen.
//! It composes the views the other modules render; it owns no workspace state.

use super::{
    WorkspacesView, app_updates, bind_button_action,
    browser_session::BrowserScreen,
    design::{
        self, ActiveCateTheme, Glyph, Tone,
        metrics::{
            DIALOG_TOP, HEADER_HEIGHT, RADIUS_DIALOG, RADIUS_LG, TEXT_LG, TEXT_MD, TEXT_TITLE,
            TEXT_XL, TEXT_XS, WINDOW_CONTROLS_INSET,
        },
    },
    files_session::FilesScreen,
    palette,
    repository_session::RepositoryScreen,
    skill_catalog::SkillCatalogIntent,
    skill_sources::SkillSourcesIntent,
    worker::{BrowserIntent, FilesIntent, RepositoryIntent, Request, SavedWorkspaceAction},
    workspace_label,
    workspace_power::PowerIntent,
    workspace_settings::{SettingsViewer, WorkspaceSettingsIntent},
    workspace_share::ShareIntent,
    workspace_usage::UsageIntent,
};
use crate::native_ui::design::ui_px;
use cate_desktop::DesktopWorkspace;
use gpui_kit::{
    AnyElement, Context, Div, IntoElement, MouseButton, MouseDownEvent, ParentElement, Role,
    SharedString, Styled, Window,
    base::{Disableable, StyledExt},
    component::{
        Selectable, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
    px, relative,
};

/// A page of the settings overlay. Workspace pages are the worker's
/// workspace panels (power, scrollback, skills); device pages are local.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SettingsPage {
    Providers,
    Skills,
    SkillSources,
    Terminal,
    Passwords,
    Availability,
    General,
    Appearance,
    Notifications,
    Updates,
    Editor,
    Browser,
    Shortcuts,
    Canvas,
    Sidebar,
}

/// Opens a settings page from anywhere in the workspace window (legacy
/// `openSettings(id)`): a canvas or panel dispatches
/// `window.dispatch_action(Box::new(OpenSettingsPage(SettingsPage::Providers)), cx)`.
/// The shell's root handles it; without a shown workspace it does nothing.
#[derive(Clone, Copy, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = cate_shell, no_json)]
pub(super) struct OpenSettingsPage(pub SettingsPage);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scope {
    Workspace,
    Device,
}

impl SettingsPage {
    /// Legacy order: the workspace's pages first, agents first.
    pub(super) const ALL: [Self; 15] = [
        Self::Providers,
        Self::Skills,
        Self::SkillSources,
        Self::Terminal,
        Self::Passwords,
        Self::Availability,
        Self::General,
        Self::Appearance,
        Self::Notifications,
        Self::Updates,
        Self::Editor,
        Self::Browser,
        Self::Shortcuts,
        Self::Canvas,
        Self::Sidebar,
    ];

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Providers => "Providers",
            Self::Skills => "Skills",
            Self::SkillSources => "Skill Sources",
            Self::Terminal => "Terminal",
            Self::Passwords => "Passwords",
            Self::Availability => "Availability",
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Updates => "Updates",
            Self::Editor => "Editor",
            Self::Browser => "Browser",
            Self::Shortcuts => "Shortcuts",
            Self::Canvas => "Canvas",
            Self::Sidebar => "Sidebar",
        }
    }

    /// Extra terms settings search and the palette match (legacy row labels).
    pub(super) fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Providers => &[
                "agents",
                "providers",
                "hooks",
                "claude",
                "codex",
                "gemini",
                "cursor",
                "opencode",
            ],
            Self::Skills => &["skills", "catalog", "install"],
            Self::SkillSources => &["skill sources", "repositories", "git"],
            Self::Terminal => &["terminal", "scrollback", "history", "lines"],
            Self::Passwords => &["passwords", "logins", "saved", "credentials", "browser"],
            Self::Availability => &["availability", "power", "runtime", "stop", "sleep", "awake"],
            Self::General => &["general", "quit", "warn", "confirm"],
            Self::Appearance => &["appearance", "theme", "dark", "light", "system", "colors"],
            Self::Notifications => &["notifications", "alerts", "unfocused"],
            Self::Updates => &["updates", "version", "restart", "release"],
            Self::Editor => &["editor", "font", "size", "family", "monospace"],
            Self::Browser => &[
                "browser",
                "open links",
                "ask each time",
                "in cate",
                "system browser",
            ],
            Self::Shortcuts => &["shortcuts", "keyboard", "keys", "bindings", "hotkeys"],
            Self::Canvas => &["canvas", "snap", "grid"],
            Self::Sidebar => &["sidebar", "skills", "overview", "opacity", "tint"],
        }
    }

    /// Whether settings search `query` (lowercase, trimmed) finds this page.
    pub(super) fn matches(self, query: &str) -> bool {
        query.is_empty()
            || self.title().to_lowercase().contains(query)
            || self
                .keywords()
                .iter()
                .any(|keyword| keyword.contains(query))
    }

    /// The navigation entry's accessible name; workspace pages keep the names
    /// of the controls that used to open them.
    fn nav_label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal Settings",
            Self::Availability => "Power",
            // Unique beside the canvas's Editor and Browser tabs.
            Self::Editor => "Editor Settings",
            Self::Browser => "Browser Settings",
            // Unique beside the Hide Sidebar control.
            Self::Sidebar => "Sidebar Settings",
            page => page.title(),
        }
    }

    /// The accessible name of the overlay's close control on this page.
    fn close_label(self) -> &'static str {
        match self {
            Self::Providers => "Hide Providers",
            Self::Skills => "Hide Skills",
            Self::SkillSources => "Hide Skill Sources",
            Self::Terminal => "Hide Terminal Settings",
            Self::Passwords => "Hide Passwords",
            Self::Availability => "Hide Power",
            Self::General => "Hide General",
            Self::Appearance => "Hide Appearance",
            Self::Notifications => "Hide Notifications",
            Self::Updates => "Hide Updates",
            Self::Editor => "Hide Editor Settings",
            Self::Browser => "Hide Browser Settings",
            Self::Shortcuts => "Hide Shortcuts",
            Self::Canvas => "Hide Canvas Settings",
            Self::Sidebar => "Hide Sidebar Settings",
        }
    }

    /// The icon of this page's group (legacy `GROUP_ICONS`).
    fn group_glyph(self) -> Glyph {
        match self {
            Self::Providers | Self::Skills | Self::SkillSources => Glyph::Sparkles,
            Self::Terminal | Self::Passwords | Self::Editor | Self::Browser | Self::Shortcuts => {
                Glyph::Wrench
            }
            Self::Availability => Glyph::Server,
            Self::General | Self::Appearance | Self::Notifications | Self::Updates => {
                Glyph::Settings2
            }
            Self::Canvas | Self::Sidebar => Glyph::LayoutDashboard,
        }
    }

    /// The accessible name of this page's group row. Device groups say so:
    /// both sections have a Tools group.
    fn group_label(self) -> String {
        match self.scope() {
            Scope::Workspace => format!("{} settings", self.group()),
            Scope::Device => format!("Device {} settings", self.group()),
        }
    }

    /// Whether `other` is in this page's group of the same section.
    fn shares_group(self, other: Self) -> bool {
        self.scope() == other.scope() && self.group() == other.group()
    }

    /// Whether this page is saved on this device, so it shows without a
    /// workspace (on Welcome).
    pub(super) fn is_device(self) -> bool {
        self.scope() == Scope::Device
    }

    fn scope(self) -> Scope {
        match self {
            Self::Providers
            | Self::Skills
            | Self::SkillSources
            | Self::Terminal
            | Self::Passwords
            | Self::Availability => Scope::Workspace,
            _ => Scope::Device,
        }
    }

    fn group(self) -> &'static str {
        match self {
            Self::Providers | Self::Skills | Self::SkillSources => "Agents",
            Self::Terminal | Self::Passwords | Self::Editor | Self::Browser | Self::Shortcuts => {
                "Tools"
            }
            Self::Availability => "Runtime",
            Self::General | Self::Appearance | Self::Notifications | Self::Updates => "General",
            Self::Canvas | Self::Sidebar => "Layout",
        }
    }
}

/// One row of the settings navigation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NavRow {
    /// A group's row; it opens `first`.
    Group {
        first: SettingsPage,
        active: bool,
    },
    Page(SettingsPage),
}

/// The navigation of `scope` while `page` shows: each group with a page
/// matching `query`, and under it (legacy) only the shown page's group's
/// pages. A search lists every page it finds.
fn navigation_rows(page: SettingsPage, query: &str, scope: Scope) -> Vec<NavRow> {
    let mut rows = Vec::new();
    let mut group = "";
    for entry in SettingsPage::ALL
        .into_iter()
        .filter(|p| p.scope() == scope && p.matches(query))
    {
        let active = entry.shares_group(page);
        if entry.group() != group {
            group = entry.group();
            rows.push(NavRow::Group {
                first: entry,
                active,
            });
        }
        if active || !query.is_empty() {
            rows.push(NavRow::Page(entry));
        }
    }
    rows
}

/// Which workspace pages the worker currently has open.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct OpenPages {
    pub skills: bool,
    pub skill_sources: bool,
    pub terminal: bool,
    pub availability: bool,
    pub browser: bool,
    pub passwords: bool,
}

impl OpenPages {
    /// `None` for device pages, which the worker does not track.
    fn get(self, page: SettingsPage) -> Option<bool> {
        match page {
            SettingsPage::Skills => Some(self.skills),
            SettingsPage::SkillSources => Some(self.skill_sources),
            SettingsPage::Terminal => Some(self.terminal),
            SettingsPage::Availability => Some(self.availability),
            SettingsPage::Browser => Some(self.browser),
            SettingsPage::Passwords => Some(self.passwords),
            _ => None,
        }
    }
}

/// The page the overlay shows: the one picked here, else a workspace page
/// the worker has open.
pub(super) fn shown_page(picked: Option<SettingsPage>, open: OpenPages) -> Option<SettingsPage> {
    picked.or_else(|| {
        SettingsPage::ALL
            .into_iter()
            .find(|page| open.get(*page) == Some(true))
    })
}

/// The Settings shortcut returns to the current page or starts on Appearance.
pub(super) fn settings_shortcut_page(
    picked: Option<SettingsPage>,
    open: OpenPages,
) -> SettingsPage {
    shown_page(picked, open).unwrap_or(SettingsPage::Appearance)
}

/// The workspace pages to toggle, in order, so that only `target` is open:
/// every other open page closes first, then the target opens.
pub(super) fn page_toggles(open: OpenPages, target: Option<SettingsPage>) -> Vec<SettingsPage> {
    let mut toggles: Vec<_> = SettingsPage::ALL
        .into_iter()
        .filter(|page| Some(*page) != target && open.get(*page) == Some(true))
        .collect();
    if let Some(target) = target
        && open.get(target) == Some(false)
    {
        toggles.push(target);
    }
    toggles
}

pub(super) fn drag_window(event: &MouseDownEvent, window: &mut Window) {
    if event.click_count >= 2 {
        window.titlebar_double_click();
    } else {
        window.start_window_move();
    }
}

impl WorkspacesView {
    pub(super) fn open_pages(&self) -> OpenPages {
        match &self.snapshot.screen {
            super::Screen::Workspace {
                power,
                workspace_settings,
                saved_passwords,
                skills,
                ..
            } => OpenPages {
                skills: skills.catalog.open,
                skill_sources: skills.sources.open,
                terminal: workspace_settings.viewing(SettingsViewer::Terminal),
                availability: power.open,
                browser: workspace_settings.viewing(SettingsViewer::Browser),
                passwords: saved_passwords.open,
            },
            _ => OpenPages::default(),
        }
    }

    /// Shows `page` in the settings overlay of the shown workspace (the
    /// `OpenSettingsPage` route other views dispatch).
    pub(super) fn open_settings(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        let folder = match &self.snapshot.screen {
            super::Screen::Workspace { folder, .. } => Some(folder.clone()),
            super::Screen::Welcome if page.is_device() => None,
            _ => return,
        };
        self.palette = None;
        self.whats_new_open = false;
        self.show_settings_in(folder.as_ref(), Some(page), cx);
    }

    /// `show_settings` for the shown workspace, or device settings on
    /// Welcome when there is none.
    pub(super) fn show_settings_in(
        &mut self,
        folder: Option<&DesktopWorkspace>,
        target: Option<SettingsPage>,
        cx: &mut Context<Self>,
    ) {
        match folder {
            Some(folder) => self.show_settings(folder, target, cx),
            None => self.show_device_settings(target, cx),
        }
    }

    /// Shows the device page `target` without a workspace, or closes the
    /// overlay. Workspace pages are not shown here.
    pub(super) fn show_device_settings(
        &mut self,
        target: Option<SettingsPage>,
        cx: &mut Context<Self>,
    ) {
        if target.is_some_and(|page| !page.is_device()) {
            return;
        }
        if target.is_none() {
            self.settings_search = None;
        }
        self.settings_page = target;
        cx.notify();
    }

    /// Shows `target` in the settings overlay, or closes it.
    pub(super) fn show_settings(
        &mut self,
        folder: &DesktopWorkspace,
        target: Option<SettingsPage>,
        cx: &mut Context<Self>,
    ) {
        for page in page_toggles(self.open_pages(), target) {
            let folder = folder.clone();
            self.request(
                match page {
                    SettingsPage::Skills => Request::SkillCatalog {
                        folder,
                        intent: SkillCatalogIntent::Toggle,
                    },
                    SettingsPage::SkillSources => Request::SkillSources {
                        folder,
                        intent: SkillSourcesIntent::Toggle,
                    },
                    SettingsPage::Terminal => Request::WorkspaceSettings {
                        folder,
                        intent: WorkspaceSettingsIntent::Toggle(SettingsViewer::Terminal),
                    },
                    SettingsPage::Availability => Request::Power {
                        folder,
                        intent: PowerIntent::Toggle,
                    },
                    SettingsPage::Browser => Request::WorkspaceSettings {
                        folder,
                        intent: WorkspaceSettingsIntent::Toggle(SettingsViewer::Browser),
                    },
                    SettingsPage::Passwords => Request::SavedPasswords {
                        folder,
                        intent: super::saved_passwords::SavedPasswordsIntent::Toggle,
                    },
                    _ => continue,
                },
                cx,
            );
        }
        if target.is_none() {
            self.settings_search = None;
        }
        self.settings_page = target;
        cx.notify();
    }

    /// The draggable top strip of screens without the sidebar.
    fn title_strip(&self, cx: &Context<Self>) -> Div {
        div()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .w_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, event: &MouseDownEvent, window, _| drag_window(event, window)),
            )
    }

    /// The header above the main area: workspace name and runtime status.
    pub(super) fn workspace_header(
        &self,
        folder: &DesktopWorkspace,
        status_text: SharedString,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        div()
            .id("workspace-header")
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .pr_3()
            .pl(px(if self.sidebar_hidden {
                WINDOW_CONTROLS_INSET
            } else {
                12.0
            }))
            .bg(theme.titlebar)
            .border_b_1()
            .border_color(theme.border_subtle)
            .when(self.sidebar_hidden, |header| {
                header.child(bind_button_action(
                    design::icon_button("show-sidebar", Glyph::PanelLeft, "Show Sidebar"),
                    cx,
                    |view, _, cx| {
                        view.sidebar_hidden = false;
                        cx.notify();
                    },
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, event: &MouseDownEvent, window, _| {
                            drag_window(event, window)
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(ui_px(320.0))
                            .truncate()
                            .text_size(ui_px(TEXT_TITLE))
                            .text_color(theme.text_primary)
                            .child(self.snapshot.history.name(folder)),
                    )
                    .child(
                        div()
                            .id("workspace-runtime-status")
                            .role(Role::Label)
                            .aria_value(status_text.clone())
                            .min_w_0()
                            .truncate()
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_muted)
                            // Legacy shows no status while all is well.
                            .when(
                                status_text.as_ref() != super::worker::TRUSTED_STATUS,
                                |status| status.child(status_text),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// A modal card over the window (legacy `OverlayModal`). `close` names
    /// the header's close control and what it does.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors overlay_sized, the shared modal card builder"
    )]
    pub(super) fn overlay(
        &self,
        id: &'static str,
        title: SharedString,
        close_label: &'static str,
        close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        navigation: Option<AnyElement>,
        body: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.overlay_sized(
            id,
            title,
            close_label,
            close,
            navigation,
            body,
            (1040.0, 820.0),
            cx,
        )
    }

    /// `overlay` with the card's largest size (legacy `min(width, 92vw)` by
    /// `min(height, 76vh)`, its top at 12vh like every legacy dialog).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn overlay_sized(
        &self,
        id: &'static str,
        title: SharedString,
        close_label: &'static str,
        close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        navigation: Option<AnyElement>,
        body: AnyElement,
        (width, height): (f32, f32),
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        div()
            .id(id)
            .absolute()
            .inset_0()
            .occlude()
            .bg(design::backdrop())
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_none().h(relative(DIALOG_TOP)))
            .child(
                div()
                    .id(SharedString::from(format!("{id}-dialog")))
                    .role(Role::Dialog)
                    .aria_label(title.clone())
                    .w(relative(0.92))
                    .max_w(ui_px(width))
                    .h(relative(0.76))
                    .max_h(ui_px(height))
                    .flex()
                    .rounded(ui_px(RADIUS_DIALOG))
                    .border_1()
                    .border_color(design::dialog_border())
                    .bg(theme.surface[1])
                    .overflow_hidden()
                    .shadow_lg()
                    .when_some(navigation, |card, navigation| {
                        card.child(
                            div()
                                .w(ui_px(220.0))
                                .h_full()
                                .flex_none()
                                .border_r_1()
                                .border_color(theme.border_subtle)
                                .bg(theme.surface[0])
                                .child(navigation),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(ui_px(44.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .pl_5()
                                    .pr_3()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(ui_px(TEXT_TITLE))
                                            .text_color(theme.text_primary)
                                            .child(title),
                                    )
                                    .child(bind_button_action(
                                        design::icon_button(
                                            SharedString::from(format!("{id}-close")),
                                            Glyph::Close,
                                            close_label,
                                        ),
                                        cx,
                                        move |view, _, cx| close(view, cx),
                                    )),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("{id}-body")))
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .px_6()
                                    .pb_6()
                                    .child(body),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// The content of the device page `page` (for Browser, its device part);
    /// `None` for workspace pages.
    pub(super) fn device_settings_content(
        &mut self,
        page: SettingsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(match page {
            SettingsPage::General => self.general_page(cx),
            SettingsPage::Appearance => self.appearance_page(cx),
            SettingsPage::Notifications => self.notifications_page(cx),
            SettingsPage::Updates => self.updates_page(cx),
            SettingsPage::Editor => Self::editor_page(&mut self.editor_settings_inputs, window, cx),
            SettingsPage::Browser => self.browser_page(cx),
            SettingsPage::Shortcuts => self.shortcuts_page(cx),
            SettingsPage::Canvas => self.canvas_page(cx),
            SettingsPage::Sidebar => Self::sidebar_page(&mut self.sidebar_settings_inputs, cx),
            SettingsPage::Providers
            | SettingsPage::Skills
            | SettingsPage::SkillSources
            | SettingsPage::Terminal
            | SettingsPage::Passwords
            | SettingsPage::Availability => return None,
        })
    }

    /// The settings overlay on `page`: grouped navigation beside the page.
    pub(super) fn settings_overlay(
        &self,
        folder: Option<&DesktopWorkspace>,
        page: SettingsPage,
        content: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let query = self
            .settings_search
            .as_ref()
            .map(|search| search.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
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
        let mut matched = 0;
        let workspace_section = folder.map(|folder| {
            (
                Scope::Workspace,
                self.snapshot.history.name(folder),
                Glyph::FolderOpen,
            )
        });
        for (scope, title, glyph) in workspace_section.into_iter().chain([(
            Scope::Device,
            "Device".to_owned(),
            Glyph::Laptop,
        )]) {
            navigation = navigation.child(
                div()
                    .h(ui_px(28.0))
                    .px_2()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ui_px(TEXT_MD))
                    .text_color(theme.text_muted)
                    .child(design::icon(glyph).size(ui_px(13.0)))
                    .child(div().min_w_0().truncate().child(title)),
            );
            for row in navigation_rows(page, &query, scope) {
                let entry = match row {
                    NavRow::Group { first, active } => {
                        matched += 1;
                        navigation =
                            navigation.child(self.settings_group_row(folder, first, active, cx));
                        continue;
                    }
                    NavRow::Page(entry) => entry,
                };
                let folder = folder.cloned();
                navigation = navigation.child(
                    div().ml_6().child(bind_button_action(
                        Button::new(SharedString::from(format!(
                            "settings-page-{}",
                            entry.title()
                        )))
                        .ghost()
                        .xsmall()
                        .w_full()
                        .label(entry.title())
                        .child(div().flex_1())
                        .selected(entry == page)
                        .accessibility_label(entry.nav_label()),
                        cx,
                        move |view, _, cx| view.show_settings_in(folder.as_ref(), Some(entry), cx),
                    )),
                );
            }
        }
        if matched == 0 {
            navigation = navigation.child(
                div()
                    .px_2()
                    .py_3()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("No settings match."),
            );
        }
        let (scope_title, scope_description) = match (page.scope(), folder) {
            // Legacy: the name, then where it lives in the description.
            (Scope::Workspace, Some(folder)) => (
                format!("Workspace: {}", self.snapshot.history.name(folder)),
                format!(
                    "{}. Saved with the workspace. Applies for everyone connected to it.",
                    workspace_label(folder)
                ),
            ),
            _ => (
                "This device".to_owned(),
                "Saved on this computer. Applies to every workspace you open here.".to_owned(),
            ),
        };
        let body = div()
            .w_full()
            .max_w(ui_px(860.0))
            .mx_auto()
            .flex()
            .flex_col()
            .gap_5()
            .pt_2()
            .child(
                div()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(ui_px(TEXT_LG))
                            .text_color(theme.text_primary)
                            .font_semibold()
                            .child(scope_title),
                    )
                    .child(
                        div()
                            .mt_0p5()
                            .text_size(ui_px(TEXT_XS))
                            .text_color(theme.text_muted)
                            .child(scope_description),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .px_1()
                            .text_size(ui_px(TEXT_MD))
                            .text_color(theme.text_secondary)
                            .child(page.title()),
                    )
                    .child(design::card(cx).child(content.unwrap_or_else(|| {
                        div()
                            .py_3()
                            .text_size(ui_px(TEXT_MD))
                            .text_color(theme.text_muted)
                            .child("Waiting for the workspace…")
                            .into_any_element()
                    }))),
            )
            .into_any_element();
        let folder = folder.cloned();
        self.overlay(
            "settings-overlay",
            "Settings".into(),
            page.close_label(),
            move |view, cx| view.show_settings_in(folder.as_ref(), None, cx),
            Some(navigation.into_any_element()),
            body,
            cx,
        )
    }

    /// A settings group's row (legacy group button): its icon and title,
    /// highlighted while one of its pages shows; it opens its first page.
    fn settings_group_row(
        &self,
        folder: Option<&DesktopWorkspace>,
        first: SettingsPage,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let folder = folder.cloned();
        div()
            .id(SharedString::from(format!(
                "settings-group-{:?}-{}",
                first.scope(),
                first.group()
            )))
            .role(Role::Button)
            .aria_label(SharedString::from(first.group_label()))
            .mt_0p5()
            .h(ui_px(30.0))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(ui_px(design::metrics::RADIUS))
            .text_size(ui_px(TEXT_MD))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .cursor_pointer()
            .map(|row| {
                if active {
                    row.bg(theme.surface[3]).text_color(theme.text_primary)
                } else {
                    row.text_color(theme.text_secondary)
                        .hover(|row| row.bg(theme.hover).text_color(theme.text_primary))
                }
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                view.show_settings_in(folder.as_ref(), Some(first), cx)
            }))
            .child(design::icon(first.group_glyph()).size(ui_px(15.0)))
            .child(first.group())
            .into_any_element()
    }

    /// Escape on a shell overlay (legacy): What's New closes; settings clears
    /// its search first, then closes. The palette handles its own Escape.
    pub(super) fn escape_overlay(
        &mut self,
        event: &gpui_kit::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "escape"
            || event.keystroke.modifiers.modified()
            || self.palette.is_some()
        {
            return;
        }
        if self.escape_sidebar_menu(cx) {
            cx.stop_propagation();
            return;
        }
        if self.whats_new_open {
            self.whats_new_open = false;
        } else if let Some(folder) = match &self.snapshot.screen {
            super::Screen::Workspace { folder, .. } => Some(Some(folder.clone())),
            super::Screen::Welcome => Some(None),
            _ => None,
        } && shown_page(self.settings_page, self.open_pages()).is_some()
        {
            match &self.settings_search {
                Some(search) if !search.read(cx).value().is_empty() => {
                    search.update(cx, |search, cx| search.set_value("", window, cx));
                }
                _ => self.show_settings_in(folder.as_ref(), None, cx),
            }
        } else if !self.clear_sidebar_selection(cx) {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The settings search field, made when the overlay first shows.
    pub(super) fn ensure_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_search.is_some() {
            return;
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        self.settings_search = Some(search);
    }

    /// Runs a confirmed command palette entry.
    /// Shows the Files view: back to the tree from an open file (legacy
    /// "Browse Files"), else opened (a canvas Files panel gives it back).
    fn files_view_intent(&self) -> FilesIntent {
        let super::Screen::Workspace { files, .. } = &self.snapshot.screen else {
            return FilesIntent::Open;
        };
        let file_open = matches!(
            files,
            super::files_session::FilesScreen::Editor(..)
                | super::files_session::FilesScreen::Image(_)
                | super::files_session::FilesScreen::Pdf(_)
        );
        if self.files_mount.is_none() && file_open {
            FilesIntent::Browse
        } else {
            FilesIntent::Open
        }
    }

    pub(super) fn run_palette_entry(
        &mut self,
        entry: palette::Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use palette::{Entry, ShellCommand};

        let super::Screen::Workspace { folder, share, .. } = &self.snapshot.screen else {
            match entry {
                Entry::Command(ShellCommand::OpenFolder) => self.choose_folder(cx),
                Entry::Command(ShellCommand::OpenSshWorkspace) => {
                    self.request(Request::RemotePicker, cx)
                }
                Entry::Command(ShellCommand::JoinWorkspace) => self.request(Request::ShowJoin, cx),
                Entry::Command(ShellCommand::Settings(page))
                    if matches!(self.snapshot.screen, super::Screen::Welcome) =>
                {
                    self.show_device_settings(Some(page), cx)
                }
                Entry::Workspace { workspace, .. } => self.request(
                    Request::SavedWorkspace(workspace, SavedWorkspaceAction::Open),
                    cx,
                ),
                _ => {}
            }
            return;
        };
        let folder = folder.clone();
        let share_open = share.open;
        match entry {
            Entry::Command(command) => match command {
                ShellCommand::ShowCanvas => self.show_canvas(&folder, cx),
                ShellCommand::BrowseFiles => {
                    let intent = self.files_view_intent();
                    self.request(Request::Files { folder, intent }, cx)
                }
                ShellCommand::OpenRepository | ShellCommand::OpenPullRequests => self.request(
                    Request::Repository {
                        folder,
                        intent: RepositoryIntent::Open,
                    },
                    cx,
                ),
                ShellCommand::OpenBrowserLibrary => self.request(
                    Request::Browser {
                        folder,
                        intent: BrowserIntent::Open,
                    },
                    cx,
                ),
                ShellCommand::ShareWorkspace if !share_open => self.request(
                    Request::Share {
                        folder,
                        intent: ShareIntent::Toggle,
                    },
                    cx,
                ),
                ShellCommand::OpenUsage if !self.snapshot.historical_usage.open => self.request(
                    Request::HistoricalUsage {
                        folder,
                        intent: UsageIntent::Toggle,
                    },
                    cx,
                ),
                ShellCommand::ShareWorkspace | ShellCommand::OpenUsage => {}
                ShellCommand::Settings(page) => self.show_settings(&folder, Some(page), cx),
                ShellCommand::ToggleSidebar => {
                    self.sidebar_hidden = !self.sidebar_hidden;
                    cx.notify();
                }
                ShellCommand::BackToWorkspaces => self.request(Request::Back, cx),
                ShellCommand::ReconnectWorkspace => {
                    self.request(Request::ReconnectWorkspace(folder), cx)
                }
                ShellCommand::ToggleKeepAwake => self.request(
                    Request::Power {
                        folder,
                        intent: PowerIntent::ToggleKeepAwake,
                    },
                    cx,
                ),
                ShellCommand::OpenFolder => self.choose_folder(cx),
                ShellCommand::OpenSshWorkspace | ShellCommand::JoinWorkspace => {}
                ShellCommand::Canvas(command) => {
                    use super::canvas::CanvasCommand::{NewBrowser, NewFilesPanel, NewTerminal};
                    if matches!(command, NewFilesPanel | NewTerminal | NewBrowser) {
                        self.show_canvas(&folder, cx);
                    }
                    if let Some((current, canvas)) = &self.canvas
                        && *current == folder
                    {
                        canvas.update(cx, |canvas, cx| {
                            canvas.run_menu_command(command, window, cx)
                        });
                    }
                }
                ShellCommand::ShowTutorial => self.show_tutorial(window, cx),
                // Their own actions: the shell root or the focused panel runs them.
                ShellCommand::App(_) | ShellCommand::Panel { .. } => {
                    window.dispatch_action(palette::command_action(command), cx)
                }
                ShellCommand::FindInFiles => match &self.files {
                    Some((current, pane)) if *current == folder && self.files_mount.is_none() => {
                        pane.update(cx, |pane, cx| pane.focus_search(cx));
                    }
                    _ => {
                        self.find_in_files = self.files_mount.is_none();
                        let intent = self.files_view_intent();
                        self.request(Request::Files { folder, intent }, cx);
                    }
                },
            },
            Entry::NewTerminal { worktree, .. } => {
                self.show_canvas(&folder, cx);
                if let Some((current, canvas)) = &self.canvas
                    && *current == folder
                {
                    canvas.update(cx, |canvas, cx| {
                        canvas.new_terminal_in(worktree, window, cx)
                    });
                }
            }
            Entry::Workspace { current: true, .. } => {}
            Entry::Workspace { workspace, .. } => self.switch_workspace(workspace, cx),
            Entry::Panel { panel, .. } => self.reveal_panel(&folder, &panel, window, cx),
            Entry::File { path, .. } => self.open_palette_file(&folder, path, window, cx),
        }
    }

    /// The palette's sections for the shown workspace, or the welcome
    /// screen's.
    pub(super) fn palette_sections(&self) -> Vec<(&'static str, Vec<palette::Entry>)> {
        if matches!(self.snapshot.screen, super::Screen::Welcome) {
            return palette::welcome_sections(
                &self.snapshot.history.listed,
                &self.snapshot.history.recent,
            );
        }
        let super::Screen::Workspace {
            folder,
            document,
            repository,
            files,
            browser,
            ..
        } = &self.snapshot.screen
        else {
            return Vec::new();
        };
        let files_available = !matches!(files, FilesScreen::Unavailable);
        let mut sections = palette::sections(
            palette::Views {
                files: self.files_mount.is_none() && files_available,
                repository: !matches!(repository, RepositoryScreen::Unavailable),
                browser_library: !matches!(browser, BrowserScreen::Unavailable),
            },
            folder,
            &self.snapshot.history.listed,
            document
                .as_deref()
                .map(|document| document.document.as_ref()),
        );
        if files_available && let Some(palette) = &self.palette {
            sections.extend(palette::file_section(
                palette.query(),
                folder,
                &self.palette_recent,
                self.snapshot.palette_files.as_deref(),
            ));
        }
        sections
    }

    /// Screens before a workspace opens: the canvas backdrop with the Cate
    /// logo above one centered column (legacy welcome page).
    pub(super) fn screen_frame(
        &self,
        heading: Option<&'static str>,
        body: AnyElement,
        settings: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let notice = self.input_error.as_ref().or(self.snapshot.notice.as_ref());
        let welcome = matches!(self.snapshot.screen, super::Screen::Welcome);
        let palette = welcome
            .then(|| self.palette_overlay(self.palette_sections(), cx))
            .flatten();
        let whats_new = (welcome && self.whats_new_open).then(|| {
            self.overlay_sized(
                "whats-new-overlay",
                self.whats_new_title().into(),
                "Hide What's New",
                |view, cx| {
                    view.whats_new_open = false;
                    cx.notify();
                },
                None,
                super::whats_new::render(&self.whats_new_since, cx),
                (640.0, 680.0),
                cx,
            )
        });
        // Legacy welcome page: this version's notes one click away.
        let whats_new_link = welcome.then(|| {
            bind_button_action(
                Button::new("welcome-whats-new")
                    .ghost()
                    .small()
                    .icon(design::icon(Glyph::FileText))
                    .label(format!("What's new in Cate {}", super::whats_new::VERSION)),
                cx,
                |view, _, cx| view.toggle_whats_new(cx),
            )
        });
        div()
            .id("workspace-window")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when(welcome, |frame| {
                frame
                    .key_context("CateWelcome")
                    .map(|frame| super::app_menu::handle(frame, cx))
                    .on_action(
                        cx.listener(|view, _: &palette::ToggleCommandPalette, window, cx| {
                            view.toggle_palette(window, cx)
                        }),
                    )
                    .on_action(cx.listener(|view, _: &palette::OpenSettings, _, cx| {
                        let page = settings_shortcut_page(view.settings_page, view.open_pages());
                        view.show_device_settings(Some(page), cx);
                    }))
                    .on_action(cx.listener(|view, action: &OpenSettingsPage, _, cx| {
                        view.open_settings(action.0, cx)
                    }))
            })
            .bg(theme.canvas)
            .text_color(theme.text_primary)
            .text_size(ui_px(TEXT_MD))
            .child(self.title_strip(cx))
            .child(
                div()
                    .id("workspace-window-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_8()
                    .pb_10()
                    .child(
                        div()
                            .mx_auto()
                            .w_full()
                            .max_w(ui_px(520.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_4()
                            .pt_10()
                            .child(design::logo(56.0, theme.text_primary))
                            .child(
                                div()
                                    .text_size(ui_px(TEXT_LG))
                                    .text_color(theme.text_secondary)
                                    .child(
                                        "An infinite canvas for your terminals, editors and browsers.",
                                    ),
                            )
                            .when_some(heading, |column, heading| {
                                column.child(
                                    div()
                                        .w_full()
                                        .pt_4()
                                        .text_size(ui_px(TEXT_XL))
                                        .font_semibold()
                                        .child(heading),
                                )
                            })
                            .children(notice.map(|notice| {
                                design::inline_notice("workspace-notice", Tone::Info, notice.clone(), cx)
                                    .w_full()
                                    .mx_0()
                            }))
                            .child(design::card(cx).w_full().p_3().child(body))
                            .children(whats_new_link),
                    ),
            )
            .children(settings)
            .children(whats_new)
            .children(palette)
            .into_any_element()
    }

    /// The welcome screen's picker: ways in, then open and recent workspaces.
    pub(super) fn welcome_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let history = &self.snapshot.history;
        let theme = cx.cate().app.clone();
        // The spacer keeps icon and label at the start of the full-width row.
        let entry = |button: Button| button.w_full().child(div().flex_1());
        let update_status = self
            .app_update
            .as_ref()
            .map(|update| *update.status.borrow());
        let update_notice = if self
            .app_update
            .as_ref()
            .is_some_and(|update| update.restored)
        {
            Some("Cate is running the previous version after an update rollback.")
        } else if update_status == Some(app_updates::Status::RestartBlocked) {
            Some("Cate could not verify the staged update.")
        } else {
            None
        };
        let update_action = update_status
            .filter(|status| *status != app_updates::Status::Checking)
            .map(|status| {
                let (id, label) = match status {
                    app_updates::Status::RestartBlocked => ("retry-app-update", "Retry Update"),
                    app_updates::Status::Restaging => ("retry-app-update", "Restaging…"),
                    _ if self.update_restart_requested => ("restart-to-update", "Restarting…"),
                    _ => ("restart-to-update", "Restart to Update"),
                };
                bind_button_action(
                    design::button(id, label).disabled(
                        self.update_restart_requested
                            || self.picker_open
                            || status == app_updates::Status::Restaging,
                    ),
                    cx,
                    move |view, _, cx| {
                        if let Some(update) = &view.app_update
                            && matches!(view.snapshot.screen, super::Screen::Welcome)
                            && *update.status.borrow() == status
                        {
                            let action = match status {
                                app_updates::Status::Ready => app_updates::Action::Restart,
                                app_updates::Status::RestartBlocked => {
                                    app_updates::Action::RetryStage
                                }
                                _ => return,
                            };
                            if update.actions.try_send(action).is_ok()
                                && matches!(action, app_updates::Action::Restart)
                            {
                                view.update_restart_requested = true;
                                cx.notify();
                            }
                        }
                    },
                )
            });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .when_some(update_notice, |body, notice| {
                body.child(
                    div()
                        .px_2()
                        .pb_1()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_secondary)
                        .child(notice),
                )
            })
            .when_some(update_action, |body, action| {
                body.child(div().pb_2().child(action))
            })
            .child(
                design::primary_button("open-folder", "Open Folder")
                    .icon(design::icon(Glyph::FolderOpen))
                    .w_full()
                    .disabled(self.picker_open)
                    .on_click(cx.listener(|view, _, _, cx| view.choose_folder(cx))),
            )
            .child(entry(bind_button_action(
                Button::new("open-ssh")
                    .ghost()
                    .small()
                    .icon(design::icon(Glyph::Server))
                    .label("Open SSH Workspace"),
                cx,
                |view, _, cx| view.request(Request::RemotePicker, cx),
            )))
            .child(entry(bind_button_action(
                Button::new("show-join-workspace")
                    .ghost()
                    .small()
                    .icon(design::icon(Glyph::Users))
                    .label("Join Workspace"),
                cx,
                |view, _, cx| view.request(Request::ShowJoin, cx),
            )))
            .when(!history.listed.is_empty(), |body| {
                body.child(Self::history_section(
                    "Open Workspaces",
                    "open-workspace",
                    &history.listed,
                    history,
                    "Close",
                    SavedWorkspaceAction::Close,
                    cx,
                ))
            })
            .when(!history.recent.is_empty(), |body| {
                body.child(Self::history_section(
                    "Recent Workspaces",
                    "recent-workspace",
                    &history.recent,
                    history,
                    "Forget",
                    SavedWorkspaceAction::Forget,
                    cx,
                ))
            })
            .text_color(theme.text_primary)
            .into_any_element()
    }

    fn history_section(
        title: &'static str,
        id: &'static str,
        paths: &[DesktopWorkspace],
        history: &super::worker::WorkspaceHistory,
        action_label: &'static str,
        action: SavedWorkspaceAction,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(design::section_label(title, cx))
            .children(paths.iter().enumerate().map(|(index, path)| {
                let label = workspace_label(path);
                // A renamed workspace shows its name (legacy `entry.name`);
                // the row's actions keep naming the location.
                let shown = history
                    .names
                    .iter()
                    .find(|(named, _)| named == path)
                    .map_or_else(|| label.clone(), |(_, name)| name.clone());
                let to_open = path.clone();
                let to_manage = path.clone();
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(bind_button_action(
                        design::nav_item((id, index), Glyph::Folder, shown, false),
                        cx,
                        move |view, _, cx| {
                            view.request(
                                Request::SavedWorkspace(
                                    to_open.clone(),
                                    SavedWorkspaceAction::Open,
                                ),
                                cx,
                            )
                        },
                    )))
                    .child(bind_button_action(
                        Button::new((action_label, index))
                            .ghost()
                            .xsmall()
                            .label(action_label)
                            .accessibility_label(format!("{action_label} Workspace {label}")),
                        cx,
                        move |view, _, cx| {
                            view.request(Request::SavedWorkspace(to_manage.clone(), action), cx)
                        },
                    ))
            }))
    }
}

impl WorkspacesView {
    /// Whether the "update ready" dialog shows: a staged update the person
    /// has not put off this session.
    fn update_dialog_shown(&self) -> bool {
        self.app_update.as_ref().is_some_and(|update| {
            update.ready_dialog_visible(
                self.update_dialog_dismissed,
                self.update_restart_requested,
                self.restart_after_back,
            )
        })
    }

    /// Restarts into the staged update. A workspace closes first, the way
    /// the workspace list restarts; the restart follows once it shows.
    pub(super) fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        if matches!(self.snapshot.screen, super::Screen::Welcome) {
            self.restart_after_back = false;
            if let Some(update) = &self.app_update
                && update.request_restart()
            {
                self.update_restart_requested = true;
            }
            cx.notify();
        } else {
            self.request(Request::Back, cx);
            self.restart_after_back = true;
        }
    }

    /// The legacy `UpdateReadyDialog`: restart now, or later.
    pub(super) fn update_ready_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.update_dialog_shown() {
            return None;
        }
        let theme = &cx.cate().app;
        let later = bind_button_action(
            design::button("update-later", "Later"),
            cx,
            |view, _, cx| {
                view.update_dialog_dismissed = true;
                cx.notify();
            },
        );
        let restart = bind_button_action(
            design::primary_button("update-restart-now", "Restart now")
                .icon(design::icon(Glyph::RotateCw)),
            cx,
            |view, _, cx| view.restart_to_update(cx),
        );
        Some(
            div()
                .id("update-ready")
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme.scrim)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("update-ready-dialog")
                        .role(Role::Dialog)
                        .aria_label("Cate update ready")
                        .w(ui_px(360.0))
                        .rounded(ui_px(RADIUS_LG))
                        .border_1()
                        .border_color(theme.border_strong)
                        .bg(theme.surface[1])
                        .shadow_lg()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_4()
                                .pt_3()
                                .text_size(ui_px(TEXT_LG))
                                .text_color(theme.text_primary)
                                .child(design::icon(Glyph::RotateCw))
                                .child("Cate update ready"),
                        )
                        .child(
                            div()
                                .px_4()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_size(ui_px(TEXT_MD))
                                        .text_color(theme.text_secondary)
                                        .child("A new version of Cate is ready to install."),
                                )
                                .child(
                                    div()
                                        .text_size(ui_px(TEXT_XS))
                                        .text_color(theme.text_muted)
                                        .child("Restart now, or later from the sidebar."),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .px_4()
                                .py_2()
                                .border_t_1()
                                .border_color(theme.border_subtle)
                                .bg(theme.surface[0])
                                .child(later)
                                .child(restart),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// A notice with actions, tinted like `inline_notice`.
pub(super) fn notice_with_actions(
    id: impl Into<gpui_kit::ElementId>,
    tone: Tone,
    message: impl Into<SharedString>,
    actions: impl IntoIterator<Item = AnyElement>,
    cx: &gpui_kit::App,
) -> AnyElement {
    design::inline_notice(id, tone, message, cx)
        .children(actions)
        .into_any_element()
}

/// What a click on a toast does (legacy toast `onClick`).
pub(super) type ToastClick = Box<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App)>;

/// A floating toast at the bottom right of the main area. With `open`, its
/// text is a button that runs it; Dismiss beside it only dismisses.
pub(super) fn toast(
    id: SharedString,
    title: String,
    body: String,
    dismiss: Button,
    open: Option<ToastClick>,
    cx: &gpui_kit::App,
) -> AnyElement {
    let theme = &cx.cate().app;
    let hover = theme.hover;
    let label = SharedString::from(format!("Show {title}"));
    div()
        .id(id.clone())
        .w_full()
        .flex()
        .items_start()
        .gap_2()
        .p_3()
        .rounded(ui_px(RADIUS_LG))
        .border_1()
        .border_color(theme.border_strong)
        .bg(theme.surface[2])
        .shadow_lg()
        .child(
            div()
                .id(SharedString::from(format!("{id}-open")))
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .when_some(open, |text, open| {
                    text.role(Role::Button)
                        .aria_label(label)
                        .cursor_pointer()
                        .rounded(ui_px(design::metrics::RADIUS))
                        .hover(move |text| text.bg(hover))
                        .on_click(open)
                })
                .child(
                    div()
                        .text_size(ui_px(TEXT_MD))
                        .text_color(theme.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_secondary)
                        .child(body),
                ),
        )
        .child(dismiss)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: OpenPages = OpenPages {
        skills: false,
        skill_sources: false,
        terminal: false,
        availability: false,
        browser: false,
        passwords: false,
    };

    #[test]
    fn the_overlay_shows_the_picked_page_or_an_open_workspace_page() {
        assert_eq!(shown_page(None, NONE), None);
        assert_eq!(
            shown_page(Some(SettingsPage::Appearance), NONE),
            Some(SettingsPage::Appearance)
        );
        let power = OpenPages {
            availability: true,
            ..NONE
        };
        assert_eq!(shown_page(None, power), Some(SettingsPage::Availability));
        assert_eq!(
            shown_page(Some(SettingsPage::Notifications), power),
            Some(SettingsPage::Notifications)
        );
    }

    #[test]
    fn skill_catalog_closes_before_skill_sources_or_when_dismissing_settings() {
        let catalog = OpenPages {
            skills: true,
            ..NONE
        };
        assert_eq!(shown_page(None, catalog), Some(SettingsPage::Skills));
        assert_eq!(
            page_toggles(catalog, Some(SettingsPage::SkillSources)),
            [SettingsPage::Skills, SettingsPage::SkillSources]
        );
        let sources = OpenPages {
            skill_sources: true,
            ..NONE
        };
        assert_eq!(shown_page(None, sources), Some(SettingsPage::SkillSources));
        assert_eq!(page_toggles(catalog, None), [SettingsPage::Skills]);
        assert_eq!(shown_page(None, NONE), None);
    }

    #[test]
    fn switching_pages_closes_others_before_opening_the_target() {
        let open = OpenPages {
            skills: true,
            availability: true,
            ..NONE
        };
        assert_eq!(
            page_toggles(open, Some(SettingsPage::Terminal)),
            [
                SettingsPage::Skills,
                SettingsPage::Availability,
                SettingsPage::Terminal
            ]
        );
        assert_eq!(
            page_toggles(open, Some(SettingsPage::Skills)),
            [SettingsPage::Availability]
        );
        assert_eq!(
            page_toggles(open, None),
            [SettingsPage::Skills, SettingsPage::Availability]
        );
        assert!(page_toggles(NONE, Some(SettingsPage::Appearance)).is_empty());
        // Settings → Browser opens the workspace settings observation.
        assert_eq!(
            page_toggles(NONE, Some(SettingsPage::Browser)),
            [SettingsPage::Browser]
        );
        // Leaving Settings → Passwords closes it, dropping a shown password.
        let passwords = OpenPages {
            passwords: true,
            ..NONE
        };
        assert_eq!(
            page_toggles(passwords, Some(SettingsPage::Appearance)),
            [SettingsPage::Passwords]
        );
        assert_eq!(page_toggles(passwords, None), [SettingsPage::Passwords]);
        assert!(page_toggles(NONE, None).is_empty());
    }

    #[test]
    fn workspace_pages_keep_the_accessible_names_probes_press() {
        let names: Vec<_> = SettingsPage::ALL
            .iter()
            .map(|page| (page.nav_label(), page.close_label()))
            .collect();
        assert_eq!(
            names,
            [
                ("Providers", "Hide Providers"),
                ("Skills", "Hide Skills"),
                ("Skill Sources", "Hide Skill Sources"),
                ("Terminal Settings", "Hide Terminal Settings"),
                ("Passwords", "Hide Passwords"),
                ("Power", "Hide Power"),
                ("General", "Hide General"),
                ("Appearance", "Hide Appearance"),
                ("Notifications", "Hide Notifications"),
                ("Updates", "Hide Updates"),
                ("Editor Settings", "Hide Editor Settings"),
                ("Browser Settings", "Hide Browser Settings"),
                ("Shortcuts", "Hide Shortcuts"),
                ("Canvas", "Hide Canvas Settings"),
                ("Sidebar Settings", "Hide Sidebar Settings"),
            ]
        );
        assert_eq!(SettingsPage::Availability.title(), "Availability");
        // Both sections have a Tools group; their rows keep distinct names.
        assert_eq!(SettingsPage::Terminal.group_label(), "Tools settings");
        assert_eq!(SettingsPage::Editor.group_label(), "Device Tools settings");
        assert_eq!(SettingsPage::Availability.group_label(), "Runtime settings");
    }

    #[test]
    fn only_the_shown_pages_group_lists_its_pages_unless_searching() {
        use NavRow::{Group, Page};
        let group = |first, active| Group { first, active };
        assert_eq!(
            navigation_rows(SettingsPage::Browser, "", Scope::Device),
            [
                group(SettingsPage::General, false),
                group(SettingsPage::Editor, true),
                Page(SettingsPage::Editor),
                Page(SettingsPage::Browser),
                Page(SettingsPage::Shortcuts),
                group(SettingsPage::Canvas, false),
            ]
        );
        // The workspace's Tools group stays closed while the device's shows.
        assert_eq!(
            navigation_rows(SettingsPage::Browser, "", Scope::Workspace),
            [
                group(SettingsPage::Providers, false),
                group(SettingsPage::Terminal, false),
                group(SettingsPage::Availability, false),
            ]
        );
        assert_eq!(
            navigation_rows(SettingsPage::Appearance, "links", Scope::Device),
            [
                group(SettingsPage::Browser, false),
                Page(SettingsPage::Browser)
            ]
        );
        assert!(navigation_rows(SettingsPage::Appearance, "nothing", Scope::Device).is_empty());
        // Legacy Layout group: Canvas, then Sidebar.
        assert_eq!(
            navigation_rows(SettingsPage::Sidebar, "", Scope::Device),
            [
                group(SettingsPage::General, false),
                group(SettingsPage::Editor, false),
                group(SettingsPage::Canvas, true),
                Page(SettingsPage::Canvas),
                Page(SettingsPage::Sidebar),
            ]
        );
        assert_eq!(
            SettingsPage::Sidebar.group_label(),
            "Device Layout settings"
        );
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_settings.rs"]
mod phase2_desktop_app;
