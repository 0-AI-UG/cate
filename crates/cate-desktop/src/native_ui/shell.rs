//! The application shell: window chrome, the left sidebar, the workspace
//! header and notices, the settings overlay, dialogs and the welcome screen.
//! It composes the views the other modules render; it owns no workspace state.

use super::{
    RepositoryIntent, WorkspacesView, app_updates, bind_button_action,
    computer_settings::ComputerIntent,
    design::{
        self, ActiveCateTheme, Glyph,
        metrics::{
            DIALOG_TOP, HEADER_HEIGHT, RADIUS_DIALOG, RADIUS_LG, TEXT_LG, TEXT_MD, TEXT_TITLE,
            TEXT_XS,
        },
    },
    palette,
    repository::RepositoryTab,
    repository_session::RepositoryScreen,
    settings_window,
    worker::Request,
    workspace_picker::list_hints,
    workspace_power::PowerIntent,
    workspace_share::{self, ShareIntent},
    workspace_usage::UsageIntent,
};
use crate::native_ui::design::ui_px;
use cate_client::THIS_COMPUTER;
use gpui_kit::{
    AnyElement, Context, Div, IntoElement, MouseButton, MouseDownEvent, ParentElement, Role,
    SharedString, Styled, Window,
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        input::{InputEvent, InputState},
    },
    div, linear_color_stop, linear_gradient,
    prelude::*,
    px, relative,
};

pub(super) use super::settings_window::{OpenSettingsPage, SettingsPage};

pub(super) fn drag_window(event: &MouseDownEvent, window: &mut Window) {
    if event.click_count >= 2 {
        window.titlebar_double_click();
    } else {
        window.start_window_move();
    }
}

/// An overlay about a workspace, opened without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EmptyOverlay {
    Usage,
}

/// The room legacy gives the reopen button beside the window controls.
const REOPEN_BUTTON_WIDTH: f32 = 40.0;

impl EmptyOverlay {
    /// Its id, title, the label of its Hide button and what it says.
    fn parts(self) -> [&'static str; 4] {
        match self {
            Self::Usage => [
                "usage-overlay",
                "Usage",
                "Hide Usage",
                "Open a workspace to see usage.",
            ],
        }
    }
}

impl WorkspacesView {
    pub(super) fn share_open(&self) -> bool {
        self.snapshot
            .computer
            .as_ref()
            .is_some_and(|computer| computer.share.open)
    }

    /// Share of the shown workspace's computer, else of this one.
    pub(super) fn open_share(&mut self, cx: &mut Context<Self>) {
        let key = match &self.snapshot.screen {
            super::Screen::Workspace { folder, .. } => folder.computer_key(),
            _ => THIS_COMPUTER.to_owned(),
        };
        self.open_share_of(&key, cx);
    }

    pub(super) fn open_share_of(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.share_open() {
            return;
        }
        let intent = ShareIntent::Toggle;
        self.request(
            Request::Computer(ComputerIntent::Share {
                key: Some(key.to_owned()),
                intent,
            }),
            cx,
        );
    }

    pub(super) fn close_share(&mut self, cx: &mut Context<Self>) {
        let intent = ShareIntent::Toggle;
        self.request(
            Request::Computer(ComputerIntent::Share { key: None, intent }),
            cx,
        );
    }

    /// Share of one computer, over whatever the window shows.
    pub(super) fn share_overlay(
        &mut self,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(screen) = self.snapshot.computer.clone() else {
            self.share_local = None;
            return None;
        };
        let computer = self
            .snapshot
            .history
            .sidebar
            .iter()
            .find(|one| one.computer.key == screen.key)
            .map(|one| &one.computer);
        let here = workspace_share::Here {
            this_computer: screen.key == THIS_COMPUTER,
            own: screen.device.clone(),
            others: computer.map_or_else(Vec::new, |computer| {
                computer
                    .devices
                    .iter()
                    .map(|device| device.id.clone())
                    .collect()
            }),
        };
        let title = match computer {
            Some(computer) if screen.key != THIS_COMPUTER => format!("Share {}", computer.name),
            _ => "Share this computer".to_owned(),
        };
        let mut panel =
            workspace_share::render(&mut self.share_local, &screen.share, &here, scale, cx)?;
        let mut hints = workspace_share::hints(&screen.share);
        // Nothing to choose or list on a computer that does not answer.
        if let Some(why) = settings_window::not_connected(computer) {
            panel = div()
                .px_2()
                .child(settings_window::unanswered(&screen.key, Some(&why), cx))
                .into_any_element();
            hints = (0, false);
        }
        Some(Self::list_dialog(
            "share-overlay",
            title.into(),
            380.0,
            |view, cx| view.close_share(cx),
            cx.listener(workspace_share::key),
            panel,
            list_hints(hints.0, hints.1),
            cx,
        ))
    }

    /// The draggable top strip of a main column without a canvas.
    pub(super) fn title_strip(&self, cx: &Context<Self>) -> Div {
        div()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .w_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, event: &MouseDownEvent, window, _| drag_window(event, window)),
            )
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

    /// `overlay` beside its navigation, its `children` the items of a column
    /// that `scroll` moves to one of them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn overlay_column(
        &self,
        id: &'static str,
        title: SharedString,
        close_label: &'static str,
        close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        navigation: AnyElement,
        children: Vec<AnyElement>,
        scroll: &gpui_kit::ScrollHandle,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.overlay_sized_scrolled(
            id,
            title,
            close_label,
            close,
            Some(navigation),
            None,
            children,
            Some(scroll),
            (1040.0, 820.0),
            cx,
        )
    }

    /// `overlay` with buttons of its own in the header, over a body that
    /// keeps its own margins.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn overlay_with_actions(
        &self,
        id: &'static str,
        title: SharedString,
        close_label: &'static str,
        close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        actions: AnyElement,
        body: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.overlay_sized_scrolled(
            id,
            title,
            close_label,
            close,
            None,
            Some(actions),
            vec![body],
            None,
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
        size: (f32, f32),
        cx: &Context<Self>,
    ) -> AnyElement {
        self.overlay_sized_scrolled(
            id,
            title,
            close_label,
            close,
            navigation,
            None,
            vec![body],
            None,
            size,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn overlay_sized_scrolled(
        &self,
        id: &'static str,
        title: SharedString,
        close_label: &'static str,
        close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        navigation: Option<AnyElement>,
        actions: Option<AnyElement>,
        children: Vec<AnyElement>,
        scroll: Option<&gpui_kit::ScrollHandle>,
        (width, height): (f32, f32),
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let mut flush = false;
        let close = std::rc::Rc::new(close);
        let outside = close.clone();
        div()
            .id(id)
            .absolute()
            .inset_0()
            .occlude()
            // Only outside the card, which hides the backdrop from the pointer.
            .on_click(cx.listener(move |view, _, _, cx| outside(view, cx)))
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
                    .occlude()
                    .w(relative(0.92))
                    .max_w(ui_px(width))
                    .h(relative(0.76))
                    .max_h(ui_px(height))
                    .flex()
                    .rounded(ui_px(RADIUS_DIALOG))
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(design::dialog_border())
                    .bg(theme.surface[1])
                    .overflow_hidden()
                    .shadow(design::modal_shadow())
                    .when_some(navigation, |card, navigation| {
                        card.child(
                            div()
                                .w(ui_px(220.0))
                                .h_full()
                                // The card's corners do not clip what fills them.
                                .rounded_l(ui_px(RADIUS_DIALOG - 1.0))
                                .flex_none()
                                .border_r(crate::native_ui::design::HAIRLINE)
                                .border_color(theme.border_subtle)
                                .bg(theme.surface[0].opacity(0.4))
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
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .child(title),
                                    )
                                    .map(|header| match actions {
                                        Some(actions) => {
                                            flush = true;
                                            header.child(actions)
                                        }
                                        None => header,
                                    })
                                    .child(bind_button_action(
                                        design::muted_button(
                                            SharedString::from(format!("{id}-close")),
                                            format!("{id}-close"),
                                            Glyph::Close,
                                            14.0,
                                            close_label,
                                            cx,
                                        )
                                        .size(ui_px(28.0)),
                                        cx,
                                        move |view, _, cx| close(view, cx),
                                    )),
                            )
                            // Legacy `OverlayHeader`: what scrolls under the
                            // header fades into it over 16 points.
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("{id}-body")))
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            // A dialog with its own header buttons
                                            // keeps its own margins.
                                            .when(!flush, |body| body.px_6().pb_6())
                                            // Legacy keeps a gutter for its scroll bar.
                                            .when(scroll.is_some(), |body| body.pr(ui_px(37.5)))
                                            .when_some(scroll, |body, scroll| {
                                                // A person who scrolls or clicks keeps
                                                // the place where they are.
                                                body.track_scroll(scroll)
                                                    .on_scroll(cx.listener(|view, _, _, cx| {
                                                        view.settings_scrolled = true;
                                                        cx.notify();
                                                    }))
                                                    .on_any_mouse_down(cx.listener(
                                                        |view, _, _, _| {
                                                            view.settings_scrolled = true;
                                                        },
                                                    ))
                                            })
                                            .children(children),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .right_0()
                                            .h(ui_px(16.0))
                                            .bg(linear_gradient(
                                                180.0,
                                                linear_color_stop(theme.surface[1], 0.0),
                                                linear_color_stop(
                                                    theme.surface[1].opacity(0.0),
                                                    1.0,
                                                ),
                                            )),
                                    ),
                            ),
                    )
                    .map(|card| design::dialog(format!("{id}-dialog"), card)),
            )
            .into_any_element()
    }

    /// Escape closes the shown overlay; settings clears its search first, and
    /// the prices over Usage close alone. The palette handles its own Escape.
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
        if design::menu_open(window, cx) {
            return;
        }
        if self.cancel_panel_rename(cx) {
            cx.stop_propagation();
            return;
        }
        if let Some(prompt) = self.snapshot.ssh_prompt.clone() {
            self.request(Request::CancelSshPrompt(prompt), cx);
        } else if self.snapshot.machine_folder.is_some() {
            self.escape_machine_folder(window, cx);
        } else if self.connect.is_some() {
            self.escape_connect(window, cx);
        } else if self.workspace_picker_open {
            self.close_workspace_picker();
        } else if self.update_dialog_shown() {
            self.update_dialog_dismissed = true;
        } else if self.whats_new_open {
            self.whats_new_open = false;
        } else if self.empty_overlay.is_some() {
            self.empty_overlay = None;
        } else if self.settings_page.is_some() {
            match &self.settings_search {
                Some(search) if !search.read(cx).value().is_empty() => {
                    search.update(cx, |search, cx| search.set_value("", window, cx));
                }
                _ => self.show_settings(None, cx),
            }
        } else if self.share_open() {
            self.close_share(cx);
        } else if let Some((folder, _)) = &self.repository {
            let (folder, intent) = (folder.clone(), RepositoryIntent::Close);
            self.request(Request::Repository { folder, intent }, cx);
        } else if let super::Screen::Workspace { folder, .. } = &self.snapshot.screen
            && self.snapshot.historical_usage.open
        {
            let folder = folder.clone();
            let intent = UsageIntent::Toggle;
            self.request(Request::HistoricalUsage { folder, intent }, cx);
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings…"));
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        self.settings_search = Some(search);
    }

    pub(super) fn run_palette_entry(
        &mut self,
        entry: palette::Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use palette::{Entry, ShellCommand};

        let super::Screen::Workspace { folder, .. } = &self.snapshot.screen else {
            match entry {
                Entry::Command(ShellCommand::OpenFolder) => self.choose_folder(cx),
                Entry::Command(ShellCommand::ConnectComputer) => {
                    self.open_connect(Default::default(), cx)
                }
                Entry::Command(ShellCommand::OpenWorkspace) => {
                    self.toggle_workspace_picker(window, cx)
                }
                Entry::Command(ShellCommand::Settings) => {
                    self.show_settings(Some(self.first_settings_page()), cx)
                }
                Entry::Command(ShellCommand::ShareWorkspace) => self.open_share(cx),
                Entry::Command(ShellCommand::OpenUsage) => {
                    self.empty_overlay = Some(EmptyOverlay::Usage);
                    cx.notify();
                }
                Entry::Command(ShellCommand::ToggleSidebar) => self.toggle_sidebar(cx),
                Entry::Command(ShellCommand::ToggleKeepAwake) => {
                    self.request(Request::Computer(ComputerIntent::ToggleKeepAwake), cx)
                }
                Entry::Workspace { workspace, .. } => self.switch_workspace(workspace, cx),
                _ => {}
            }
            return;
        };
        let folder = folder.clone();
        match entry {
            Entry::Command(command) => match command {
                ShellCommand::OpenRepository => {
                    self.open_repository(&folder, RepositoryTab::SourceControl, cx)
                }
                ShellCommand::OpenPullRequests => {
                    self.open_repository(&folder, RepositoryTab::PullRequests, cx)
                }
                ShellCommand::ShareWorkspace => self.open_share(cx),
                ShellCommand::OpenUsage if !self.snapshot.historical_usage.open => self.request(
                    Request::HistoricalUsage {
                        folder,
                        intent: UsageIntent::Toggle,
                    },
                    cx,
                ),
                ShellCommand::OpenUsage => {}
                ShellCommand::Settings => self.show_settings(Some(self.first_settings_page()), cx),
                ShellCommand::ToggleSidebar => self.toggle_sidebar(cx),
                ShellCommand::OpenWorkspace => self.toggle_workspace_picker(window, cx),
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
                ShellCommand::ConnectComputer => self.open_connect(Default::default(), cx),
                ShellCommand::Canvas(command) => {
                    use super::canvas::CanvasCommand::{
                        NewBrowser, NewFilesPanel, NewReview, NewTerminal,
                    };
                    if matches!(
                        command,
                        NewFilesPanel | NewTerminal | NewBrowser | NewReview
                    ) {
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
                ShellCommand::Workspace(command) => {
                    self.run_workspace_command(&folder, command, window, cx)
                }
                ShellCommand::ShowTutorial => self.show_tutorial(window, cx),
                // Their own actions: the shell root or the focused panel runs them.
                ShellCommand::App(_) | ShellCommand::Panel { .. } => {
                    window.dispatch_action(palette::command_action(command), cx)
                }
            },
            Entry::NewPanel { kind, worktree, .. } => {
                self.show_canvas(&folder, cx);
                if let Some((current, canvas)) = &self.canvas
                    && *current == folder
                {
                    canvas.update(cx, |canvas, cx| {
                        canvas.new_panel_in(kind, worktree, window, cx)
                    });
                }
            }
            Entry::Workspace { current: true, .. } => {}
            Entry::Workspace { workspace, .. } => self.switch_workspace(workspace, cx),
            Entry::Panel { panel, .. } => self.reveal_panel(&folder, &panel, window, cx),
            Entry::File { path, .. } => self.open_palette_file(&folder, path, window, cx),
        }
    }

    /// The palette's sections for the shown workspace, or those that need
    /// none.
    pub(super) fn palette_sections(
        &self,
        cx: &gpui_kit::App,
    ) -> Vec<(&'static str, Vec<palette::Entry>)> {
        let super::Screen::Workspace {
            folder,
            document,
            repository,
            worktree_lifecycle,
            ..
        } = &self.snapshot.screen
        else {
            return palette::welcome_sections(&self.snapshot.history.listed);
        };
        let files_available = document
            .as_ref()
            .is_some_and(|document| document.file_attachment.is_some());
        let (panel, claims) = self
            .canvas
            .as_ref()
            .map(|(_, canvas)| {
                let canvas = canvas.read(cx);
                (canvas.focused_actions(), canvas.focused_claims())
            })
            .unwrap_or_default();
        let mut sections = palette::sections(
            palette::Views {
                repository: !matches!(repository, RepositoryScreen::Unavailable),
                panel,
                claims,
                canvas_shown: self.canvas_on_screen(cx),
                unchangeable: !self.snapshot.history.changeable(folder),
            },
            folder,
            &self.snapshot.history.listed,
            document
                .as_deref()
                .map(|document| document.document.as_ref()),
            &worktree_lifecycle.checkouts,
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

    /// The window every screen shows in: sidebar, main column and, over
    /// them, what the caller adds. The shell's actions run from here.
    pub(super) fn window_frame(&self, cx: &Context<Self>) -> gpui_kit::Stateful<Div> {
        let theme = &cx.cate().app;
        div()
            .id("workspace-window")
            .when(self.workspace_on_canvas().is_none(), |frame| {
                frame.track_focus(&self.screen_focus)
            })
            .size_full()
            .relative()
            .flex()
            .bg(theme.surface[0])
            .text_color(theme.text_primary)
            .text_size(ui_px(TEXT_MD))
            .line_height(gpui_kit::relative(1.5))
            .capture_any_mouse_down(
                cx.listener(|view, _, _, _| super::presence_chrome::interact(&view.presence)),
            )
            .capture_key_down(
                cx.listener(|view, _, _, _| super::presence_chrome::interact(&view.presence)),
            )
            .capture_key_down(
                cx.listener(|view, event, window, cx| view.tour_key(event, window, cx)),
            )
            .on_action(
                cx.listener(|view, _: &palette::ToggleCommandPalette, window, cx| {
                    view.toggle_palette(window, cx)
                }),
            )
            .on_action(
                cx.listener(|view, _: &palette::ToggleSidebar, _, cx| view.toggle_sidebar(cx)),
            )
            .on_action(cx.listener(|view, _: &palette::OpenSettings, _, cx| {
                view.show_settings(Some(view.first_settings_page()), cx);
            }))
            .on_action(cx.listener(|view, action: &OpenSettingsPage, _, cx| {
                view.open_settings(action.0, cx)
            }))
            .map(|root| super::app_menu::handle(root, cx))
            .on_drag_move(cx.listener(
                |view, event: &gpui_kit::DragMoveEvent<super::sidebar::SidebarResize>, _, cx| {
                    view.drag_sidebar(event, cx)
                },
            ))
            .on_drop(
                cx.listener(|view, _: &super::sidebar::SidebarResize, _, cx| {
                    view.save_sidebar_width(cx)
                }),
            )
    }

    /// The column beside the sidebar.
    pub(super) fn main_column(&self, cx: &Context<Self>) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .flex()
            .flex_col()
            .bg(cx.cate().app.canvas)
    }

    /// Whether the sidebar shows. A desktop that could not start has nothing
    /// to list.
    pub(super) fn sidebar_shown(&self) -> bool {
        !self.sidebar_hidden && !matches!(self.snapshot.screen, super::Screen::Unavailable)
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.set_sidebar_hidden(!self.sidebar_hidden, cx);
    }

    /// Legacy `LeftSidebarReopen`: beside the window controls.
    /// What the window's top left holds while the sidebar is hidden.
    pub(super) fn leading_inset(&self) -> f32 {
        if self.sidebar_hidden {
            design::metrics::window_controls(self.fullscreen) + REOPEN_BUTTON_WIDTH
        } else {
            0.0
        }
    }

    pub(super) fn show_sidebar_button(&self, cx: &Context<Self>) -> Option<Div> {
        self.sidebar_hidden.then(|| {
            let muted = cx.cate().app.text_muted;
            div()
                .absolute()
                .top_0()
                .left_0()
                .h(px(HEADER_HEIGHT))
                .pl(px(design::metrics::toggle_inset(self.fullscreen)))
                .flex()
                .items_center()
                // A press on it is none on the strip that moves the window.
                .child(
                    div().occlude().child(bind_button_action(
                        design::muted_icon_button(
                            "show-sidebar",
                            Glyph::PanelLeft,
                            "Show Sidebar",
                            cx,
                        )
                        .relative()
                        // Legacy `SidebarToggleIcon`: the pane fills in while
                        // the sidebar is hidden.
                        .child(
                            div()
                                .absolute()
                                .left(ui_px(6.0))
                                .top(ui_px(6.0))
                                .w(ui_px(4.0))
                                .h(ui_px(12.0))
                                .rounded_l(ui_px(1.0))
                                .bg(muted.opacity(0.9)),
                        ),
                        cx,
                        |view, _, cx| view.toggle_sidebar(cx),
                    )),
                )
        })
    }

    /// The overlay over a screen without a canvas: this device's settings,
    /// Usage, which has nothing to count, or What's New.
    pub(super) fn device_overlay(
        &mut self,
        settings: Vec<(SettingsPage, AnyElement)>,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(page) = self.settings_page {
            Some(self.settings_overlay(page, settings, cx))
        } else if let Some(share) = self.share_overlay(scale, cx) {
            Some(share)
        } else if let Some(empty) = self.empty_overlay {
            let [id, title, hide, text] = empty.parts();
            Some(
                self.overlay(
                    id,
                    title.into(),
                    hide,
                    |view, cx| {
                        view.empty_overlay = None;
                        cx.notify();
                    },
                    None,
                    div()
                        .id("overlay-without-workspace")
                        .role(Role::Label)
                        .aria_label(text)
                        .p_4()
                        .text_color(cx.cate().app.text_muted)
                        .child(text)
                        .into_any_element(),
                    cx,
                ),
            )
        } else {
            self.whats_new_open.then(|| self.whats_new_overlay(cx))
        }
    }

    pub(super) fn toggle_empty_overlay(&mut self, overlay: EmptyOverlay, cx: &mut Context<Self>) {
        self.empty_overlay = (self.empty_overlay != Some(overlay)).then_some(overlay);
        cx.notify();
    }

    /// This version's notes.
    pub(super) fn whats_new_overlay(&self, cx: &Context<Self>) -> AnyElement {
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
    }

    /// The welcome page: the canvas backdrop with the Cate logo above one
    /// centered column with the ways in, then open and recent workspaces. A
    /// desktop that could not start says why there.
    pub(super) fn welcome(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.cate().app.clone();
        let welcome = matches!(self.snapshot.screen, super::Screen::Welcome);
        let notice = self.snapshot.notice.as_ref().map(|notice| {
            design::inline_notice("workspace-notice", notice.clone(), cx)
                .w_full()
                .mx_0()
        });
        let picker = welcome.then(|| {
            design::card(cx)
                .w_full()
                .p_2()
                // Legacy `CARD_SURFACE`.
                .rounded(ui_px(10.0))
                .border_color(design::dialog_border())
                .shadow(design::modal_shadow())
                .text_color(theme.text_primary)
                .child(self.workspace_picker(window.viewport_size().height * 0.4, cx))
        });
        const SENTENCE: &str = "An infinite canvas for your terminals, editors and browsers.";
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
        self.main_column(cx)
            .when(welcome, |frame| {
                frame.children(super::canvas::grid::render(
                    cate_model::Point { x: 0.0, y: 0.0 },
                    1.0,
                    self.snapshot.canvas_grid_style,
                    self.snapshot.canvas_opacity.grid,
                    cx.cate(),
                ))
            })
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
                            .max_w(ui_px(448.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_4()
                            .pt_10()
                            .child(design::logo(64.0, theme.text_primary))
                            .child(
                                div()
                                    .id("welcome-sentence")
                                    .role(Role::Label)
                                    .aria_label(SENTENCE)
                                    .text_size(ui_px(15.0))
                                    .text_color(theme.text_secondary)
                                    .text_center()
                                    .child(SENTENCE),
                            )
                            .children(notice)
                            .children(picker)
                            .children(whats_new_link),
                    ),
            )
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

    /// Restarts into the staged update, or stages a blocked one again. A
    /// workspace closes first, the way the workspace list restarts; the
    /// restart follows once it shows.
    pub(super) fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        let at_welcome = matches!(self.snapshot.screen, super::Screen::Welcome);
        let status = (self.app_update.as_ref()).map(|update| *update.status.borrow());
        match restart_step(at_welcome, status.as_ref()) {
            RestartStep::LeaveWorkspace => {
                self.request(Request::Back, cx);
                self.restart_after_back = true;
                return;
            }
            RestartStep::StageAgain => {
                if let Some(update) = &self.app_update {
                    let _ = update.actions.try_send(app_updates::Action::RetryStage);
                }
            }
            RestartStep::Restart => {
                if (self.app_update.as_ref()).is_some_and(|update| update.request_restart()) {
                    self.update_restart_requested = true;
                }
            }
        }
        self.restart_after_back = false;
        cx.notify();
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
                        .border(crate::native_ui::design::HAIRLINE)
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
                                .border_t(crate::native_ui::design::HAIRLINE)
                                .border_color(theme.border_subtle)
                                .bg(theme.surface[0])
                                .child(later)
                                .child(restart),
                        )
                        .map(|card| design::dialog("update-ready-dialog", card)),
                )
                .into_any_element(),
        )
    }
}

/// What "Restart now" does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestartStep {
    /// The restart follows once the welcome screen shows.
    LeaveWorkspace,
    /// The staged update could not be applied: it is staged again.
    StageAgain,
    Restart,
}

fn restart_step(at_welcome: bool, status: Option<&app_updates::Status>) -> RestartStep {
    if !at_welcome {
        RestartStep::LeaveWorkspace
    } else if status == Some(&app_updates::Status::RestartBlocked) {
        RestartStep::StageAgain
    } else {
        RestartStep::Restart
    }
}

#[cfg(test)]
mod restart_tests {
    use super::*;

    #[test]
    fn restarting_to_update_leaves_the_workspace_first_and_stages_a_blocked_update_again() {
        use app_updates::Status;
        let ready = Some(&Status::Ready);
        let blocked = Some(&Status::RestartBlocked);
        assert_eq!(restart_step(false, ready), RestartStep::LeaveWorkspace);
        assert_eq!(restart_step(false, blocked), RestartStep::LeaveWorkspace);
        assert_eq!(restart_step(true, ready), RestartStep::Restart);
        assert_eq!(restart_step(true, blocked), RestartStep::StageAgain);
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_settings.rs"]
mod phase2_desktop_app;
