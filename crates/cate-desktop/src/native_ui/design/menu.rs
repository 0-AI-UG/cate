//! The window's one menu (Electron `ContextMenu` and `Menu`), at the pointer
//! or under the button that opened it. Every row has the same keys: Up and
//! Down move, Home and End jump, Enter picks, 1 to 9 pick a row, Right opens
//! a submenu, Left leaves it, Escape and Tab close. A row names the action it
//! runs to show that action's current key. A window root draws `layer`.

use super::{
    ActiveCateTheme,
    list_nav::{ListKey, ListNav},
    metrics::ROW_HEIGHT,
    ui_px,
};
use gpui_kit::{
    Action, Anchor, AnyElement, App, AsKeystroke, Bounds, Context, Entity, EntityId, FocusHandle,
    Global, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, Pixels, Point, Role,
    SharedString, Subscription, Window, WindowId, anchored, base::Button, canvas,
    component::kbd::Kbd, deferred, div, point, prelude::*, px, relative,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

const MIN_WIDTH: f32 = 200.0;
const MAX_WIDTH: f32 = 320.0;
/// Kept free around a menu.
const MARGIN: f32 = 8.0;

/// What a row's handler gets, so `Context::listener` can make one.
pub(in crate::native_ui) struct Picked;

type Pick = Rc<dyn Fn(&Picked, &mut Window, &mut App)>;

enum Keys {
    Of(Box<dyn Action>),
    Fixed(&'static str),
}

enum Does {
    Pick(Pick),
    Open(Vec<Vec<MenuRow>>),
}

pub(in crate::native_ui) struct MenuRow {
    id: SharedString,
    label: SharedString,
    enabled: bool,
    keys: Option<Keys>,
    does: Does,
}

impl Keys {
    /// As this platform writes it; none while the action has no key.
    fn label(&self, window: &Window) -> Option<String> {
        match self {
            Self::Of(action) => {
                let binding = window.highest_precedence_binding_for_action(action.as_ref())?;
                let keys = binding.keystrokes().iter();
                let keys: Vec<_> = keys.map(|key| Kbd::format(key.as_keystroke())).collect();
                Some(keys.join(" "))
            }
            Self::Fixed(chord) => Keystroke::parse(chord).ok().map(|key| Kbd::format(&key)),
        }
    }
}

impl MenuRow {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        pick: impl Fn(&Picked, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            enabled: true,
            keys: None,
            does: Does::Pick(Rc::new(pick)),
        }
    }

    pub fn submenu(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        groups: Vec<Vec<MenuRow>>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            enabled: groups.iter().any(|group| !group.is_empty()),
            keys: None,
            does: Does::Open(groups),
        }
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled &= enabled;
        self
    }

    /// Shows the key that runs `action`, as it is bound now.
    pub fn keys(mut self, action: Option<Box<dyn Action>>) -> Self {
        self.keys = action.map(Keys::Of);
        self
    }

    /// Shows `chord`, for a key the view itself handles.
    pub fn chord(mut self, chord: &'static str) -> Self {
        self.keys = Some(Keys::Fixed(chord));
        self
    }
}

/// A menu to open: its groups are separated by lines.
pub(in crate::native_ui) struct Menu {
    pub id: SharedString,
    pub label: SharedString,
    pub groups: Vec<Vec<MenuRow>>,
    pub at: At,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native_ui) enum At {
    Pointer(Point<Pixels>),
    /// Under this button, lined up with its right edge. Opening it again
    /// closes the menu.
    Button(Bounds<Pixels>),
}

/// The open menu of each window.
#[derive(Default)]
struct OpenMenus(BTreeMap<WindowId, Open>);

impl Global for OpenMenus {}

struct Open {
    list: Entity<MenuList>,
    at: At,
    /// What had the keyboard before.
    before: Option<FocusHandle>,
}

pub(in crate::native_ui) fn install_menus(cx: &mut App) {
    cx.set_global(OpenMenus::default());
    cx.on_window_closed(|cx, closed| {
        cx.global_mut::<OpenMenus>().0.remove(&closed);
    })
    .detach();
}

/// Opens `menu` in this window in place of the one open there.
pub(in crate::native_ui) fn show_menu(menu: Menu, window: &mut Window, cx: &mut App) {
    let toggled = matches!(menu.at, At::Button(_))
        && open_in(window, cx).is_some_and(|open| open.at == menu.at);
    close_menu(window, cx);
    if toggled || menu.groups.iter().all(Vec::is_empty) {
        return;
    }
    let before = window.focused(cx);
    let at = menu.at;
    let list = cx.new(|cx| MenuList::new(menu.id, menu.label, menu.groups, window, cx));
    list.read(cx).focus.clone().focus(window, cx);
    cx.global_mut::<OpenMenus>().0.insert(
        window.window_handle().window_id(),
        Open { list, at, before },
    );
    window.refresh();
}

/// Closes this window's menu and gives the keyboard back; false when none
/// is open.
pub(in crate::native_ui) fn close_menu(window: &mut Window, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    let Some(open) = cx.global_mut::<OpenMenus>().0.remove(&id) else {
        return false;
    };
    if let Some(before) = open.before
        && (open.list.read(cx).has_focus(window, cx) || window.focused(cx).is_none())
    {
        before.focus(window, cx);
    }
    window.refresh();
    true
}

/// Closes the menu `list` once its own handler is done, unless another one
/// opened meanwhile (a right-click elsewhere).
fn close_later(list: EntityId, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        if open_in(window, cx).is_some_and(|open| open.list.entity_id() == list) {
            close_menu(window, cx);
        }
    });
}

fn open_in<'a>(window: &Window, cx: &'a App) -> Option<&'a Open> {
    cx.try_global::<OpenMenus>()?
        .0
        .get(&window.window_handle().window_id())
}

pub(in crate::native_ui) fn menu_open(window: &Window, cx: &App) -> bool {
    open_in(window, cx).is_some()
}

/// The open menu, drawn by the window's root over everything else.
pub(in crate::native_ui) fn menu_layer(window: &Window, cx: &App) -> Option<AnyElement> {
    let open = open_in(window, cx)?;
    let (position, anchor) = match open.at {
        At::Pointer(at) => (at, Anchor::TopLeft),
        At::Button(button) => (
            point(button.right(), button.bottom() + px(4.0)),
            Anchor::TopRight,
        ),
    };
    Some(
        deferred(
            anchored()
                .anchor(anchor)
                .position(position)
                .snap_to_window_with_margin(px(MARGIN))
                .child(open.list.clone()),
        )
        .with_priority(2)
        .into_any_element(),
    )
}

struct MenuList {
    id: SharedString,
    label: SharedString,
    rows: Vec<MenuRow>,
    /// Rows that start a group after the first.
    starts: Vec<usize>,
    nav: ListNav,
    focus: FocusHandle,
    sub: Option<(usize, Entity<MenuList>)>,
    /// The list this one is a submenu of.
    parent: Option<gpui_kit::WeakEntity<MenuList>>,
    /// Where it was drawn.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _leaves: Subscription,
}

impl MenuList {
    fn new(
        id: SharedString,
        label: SharedString,
        groups: Vec<Vec<MenuRow>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        // The keyboard went elsewhere, or the window is no longer in front.
        let leaves = cx.on_focus_out(&focus, window, |list, _, window, cx| {
            if list.parent.is_none()
                && open_in(window, cx).is_some_and(|open| open.list.entity_id() == cx.entity_id())
            {
                close_later(cx.entity_id(), window, cx);
            }
        });
        let (mut rows, mut starts) = (Vec::new(), Vec::new());
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !rows.is_empty() {
                starts.push(rows.len());
            }
            rows.extend(group);
        }
        Self {
            id,
            label,
            rows,
            starts,
            nav: ListNav::default(),
            focus,
            sub: None,
            parent: None,
            bounds: Rc::default(),
            _leaves: leaves,
        }
    }

    fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window)
            || self
                .sub
                .as_ref()
                .is_some_and(|(_, sub)| sub.read(cx).has_focus(window, cx))
    }

    fn covers(&self, at: Point<Pixels>, cx: &App) -> bool {
        self.bounds.get().contains(&at)
            || self
                .sub
                .as_ref()
                .is_some_and(|(_, sub)| sub.read(cx).covers(at, cx))
    }

    /// Opens row `index`'s submenu; with the keyboard, its first row is
    /// active.
    fn open_sub(
        &mut self,
        index: usize,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent = cx.weak_entity();
        let Some(row) = self.rows.get_mut(index).filter(|row| row.enabled) else {
            return;
        };
        let Does::Open(groups) = &mut row.does else {
            return;
        };
        if !self.sub.as_ref().is_some_and(|(open, _)| *open == index) {
            // The rows move into the submenu, and back when it closes.
            let groups = std::mem::take(groups);
            let (id, label) = (format!("{}-menu", row.id).into(), row.label.clone());
            self.close_sub(cx);
            let sub = cx.new(|cx| {
                let mut sub = Self::new(id, label, groups, window, cx);
                sub.parent = Some(parent);
                sub
            });
            self.sub = Some((index, sub));
        }
        if let Some((_, sub)) = &self.sub
            && keyboard
        {
            sub.update(cx, |sub, cx| {
                sub.nav.active = sub.rows.iter().position(|row| row.enabled);
                sub.focus.focus(window, cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn close_sub(&mut self, cx: &mut Context<Self>) {
        let Some((index, sub)) = self.sub.take() else {
            return;
        };
        let groups = sub.update(cx, |sub, cx| {
            sub.close_sub(cx);
            let mut groups = vec![Vec::new()];
            for (row, entry) in sub.rows.drain(..).enumerate() {
                if sub.starts.contains(&row) {
                    groups.push(Vec::new());
                }
                groups.last_mut().expect("a group").push(entry);
            }
            groups
        });
        if let Some(row) = self.rows.get_mut(index) {
            row.does = Does::Open(groups);
        }
        cx.notify();
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.get(index).filter(|row| row.enabled) {
            Some(MenuRow {
                does: Does::Pick(pick),
                ..
            }) => {
                let pick = pick.clone();
                // The menu is gone and the keyboard back before the row
                // acts, which may move the keyboard itself.
                window.defer(cx, move |window, cx| {
                    close_menu(window, cx);
                    pick(&Picked, window, cx);
                });
            }
            Some(_) => self.open_sub(index, true, window, cx),
            None => {}
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if matches!(event.keystroke.key.as_str(), "escape" | "tab") {
            let root = open_in(window, cx).map(|open| open.list.entity_id());
            if let Some(root) = root {
                close_later(root, window, cx);
            }
            return;
        }
        let enabled: Vec<_> = self.rows.iter().map(|row| row.enabled).collect();
        match self.nav.key(&event.keystroke, &enabled) {
            Some(ListKey::Moved) => {
                self.close_sub(cx);
                cx.notify();
            }
            Some(ListKey::Pick(index)) => self.pick(index, window, cx),
            Some(ListKey::Into(index)) => self.open_sub(index, true, window, cx),
            Some(ListKey::Back) => {
                if let Some(parent) = self.parent.clone() {
                    window.defer(cx, move |window, cx| {
                        let _ = parent.update(cx, |parent, cx| {
                            parent.close_sub(cx);
                            parent.focus.clone().focus(window, cx);
                        });
                    });
                }
            }
            None => {}
        }
    }
}

impl Render for MenuList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.cate().app.clone();
        let bounds = self.bounds.clone();
        // A submenu opens to the left when the right has no room.
        let flips =
            self.bounds.get().right() + px(MAX_WIDTH + MARGIN) > window.viewport_size().width;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            if self.starts.contains(&index) {
                rows.push(
                    div()
                        .flex_none()
                        .h(px(1.0))
                        .my_1()
                        .bg(theme.border_subtle)
                        .into_any_element(),
                );
            }
            let enabled = row.enabled;
            let opens = matches!(row.does, Does::Open(_));
            let sub = self
                .sub
                .as_ref()
                .filter(|(open, _)| *open == index)
                .map(|(_, sub)| sub.clone());
            let keys = row.keys.as_ref().and_then(|keys| keys.label(window));
            rows.push(
                // A button, so that a row that is off says so; the keyboard
                // stays with the list.
                Button::new(row.id.clone())
                    .focusable(false)
                    .disabled(!enabled)
                    .role(Role::MenuItem)
                    .accessibility_label(row.label.clone())
                    .when(opens, |row| row.aria_expanded(sub.is_some()))
                    .relative()
                    .flex_none()
                    .h(ui_px(ROW_HEIGHT))
                    .px_2()
                    .justify_start()
                    .line_height(relative(1.5))
                    .gap_3()
                    .rounded_md()
                    .text_xs()
                    .text_color(if enabled {
                        theme.text_primary
                    } else {
                        theme.text_muted
                    })
                    .when(self.nav.active == Some(index), |row| {
                        row.bg(theme.hover).aria_active_descendant()
                    })
                    .child(div().flex_1().truncate().child(row.label.clone()))
                    .children(
                        keys.map(|keys| div().flex_none().text_color(theme.text_muted).child(keys)),
                    )
                    .when(opens, |row| {
                        row.child(div().flex_none().text_color(theme.text_muted).child("›"))
                    })
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .on_mouse_move(cx.listener(move |list, _, window, cx| {
                                if list.nav.active == Some(index) {
                                    return;
                                }
                                list.nav.active = Some(index);
                                list.close_sub(cx);
                                list.open_sub(index, false, window, cx);
                                cx.notify();
                            }))
                            .on_click(cx.listener(move |list, _, window, cx| {
                                cx.stop_propagation();
                                list.pick(index, window, cx);
                            }))
                    })
                    .children(sub.map(|sub| {
                        let side = div().absolute().top(px(-5.0));
                        let (side, anchor) = if flips {
                            (side.left_0(), Anchor::TopRight)
                        } else {
                            (side.right_0(), Anchor::TopLeft)
                        };
                        side.child(
                            deferred(
                                anchored()
                                    .anchor(anchor)
                                    .snap_to_window_with_margin(px(MARGIN))
                                    .child(sub),
                            )
                            .with_priority(3),
                        )
                    }))
                    .into_any_element(),
            );
        }
        div()
            .id(self.id.clone())
            .role(Role::Menu)
            .aria_label(self.label.clone())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .min_w(ui_px(MIN_WIDTH))
            .max_w(ui_px(MAX_WIDTH))
            .max_h(window.viewport_size().height - px(2.0 * MARGIN))
            .overflow_y_scroll()
            .occlude()
            .flex()
            .flex_col()
            .p_1()
            .rounded(ui_px(8.0))
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.surface[1])
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .when(self.parent.is_none(), |list| {
                list.on_mouse_down_out(cx.listener(|list, event: &MouseDownEvent, window, cx| {
                    // Its own button closes it with the click.
                    let on_button = open_in(window, cx).is_some_and(|open| match open.at {
                        At::Button(button) => button.contains(&event.position),
                        At::Pointer(_) => false,
                    });
                    if !on_button && !list.covers(event.position, cx) {
                        close_later(cx.entity_id(), window, cx);
                    }
                }))
            })
            .child(
                canvas(move |drawn, _, _| bounds.set(drawn), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(rows)
    }
}
