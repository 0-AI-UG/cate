//! The sidebar is a view of its own: it repeats what it drew last while only
//! the canvas beside it moves.

use super::WorkspacesView;
use cate_desktop::DesktopWorkspace;
use cate_model::PanelId;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Empty, Entity, Render, StyleRefinement, WeakEntity,
    Window, prelude::*, px,
};

/// What the sidebar shows that changes without the window saying so.
#[derive(Clone, Default, PartialEq)]
struct Seen {
    lit: Option<DesktopWorkspace>,
    focused: Option<PanelId>,
    fullscreen: bool,
    searching: bool,
}

pub(super) struct SidebarView {
    app: WeakEntity<WorkspacesView>,
}

impl Render for SidebarView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.app
            .update(cx, |app, cx| app.sidebar(cx))
            .unwrap_or_else(|_| Empty.into_any_element())
    }
}

pub(super) struct Sidebar {
    view: Entity<SidebarView>,
    seen: Seen,
    revision: u64,
}

impl Sidebar {
    pub fn new(cx: &mut Context<WorkspacesView>) -> Self {
        // Whatever the window says has changed may show in the sidebar.
        cx.observe_self(|app, _| app.sidebar_view.revision += 1)
            .detach();
        let app = cx.weak_entity();
        Self {
            view: cx.new(|_| SidebarView { app }),
            seen: Seen::default(),
            revision: 0,
        }
    }
}

impl WorkspacesView {
    /// The sidebar as it was drawn last, or drawn again when something it
    /// shows has changed.
    pub(super) fn sidebar_view(&mut self, cx: &Context<Self>) -> AnyElement {
        let canvas = self.canvas.as_ref();
        let seen = Seen {
            lit: self.sidebar_lit.clone(),
            focused: canvas.and_then(|(_, canvas)| canvas.read(cx).focused_panel()),
            fullscreen: self.fullscreen,
            searching: self.search_focused,
        };
        let sidebar = &mut self.sidebar_view;
        if sidebar.seen != seen {
            sidebar.seen = seen;
            sidebar.revision += 1;
        }
        let style = StyleRefinement::default()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_none();
        (sidebar.view.clone())
            .cached(style)
            .revision(sidebar.revision)
            .into_any_element()
    }
}
