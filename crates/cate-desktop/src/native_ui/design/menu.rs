//! The window's one menu (Electron `ContextMenu` and `Menu`), at the pointer
//! or beside the button that opened it. Every row has the same keys: Up and
//! Down move, Home and End jump, Enter picks, 1 to 9 pick a row, Right opens
//! a submenu, Left leaves it, Escape and Tab close. A row names the action it
//! runs to show that action's current key. An open menu takes new content
//! through `update_menu`. A window root draws `layer`. `select` is the button
//! of a setting with a list of values (Electron `DropdownSelect`).

use super::{
    ActiveCateTheme, Glyph, button,
    flyout::{Slide, attached, beside},
    icon,
    keys::Keys,
    list_nav::{ListKey, ListNav},
    metrics::ROW_HEIGHT,
    tip::{Tip, Tipped, tip_layer},
    ui_px,
};
use crate::native_ui::on_press;
use gpui_kit::{
    Action, Anchor, AnyElement, App, Bounds, Context, Entity, EntityId, FocusHandle, Global, Image,
    KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, NoAction, Pixels, Point, Role,
    ScrollHandle, SharedString, Subscription, Toggled, Window, WindowId, anchored,
    base::{Button, Disableable, Selectable},
    canvas,
    component::{Sizable, button::Button as StyledButton},
    deferred, div, img, point,
    prelude::*,
    px, relative,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, sync::Arc};

const MIN_WIDTH: f32 = 200.0;
const MAX_WIDTH: f32 = 320.0;
/// Of a list of values, which scrolls beyond it.
const SELECT_HEIGHT: f32 = 240.0;
/// Kept free around a menu.
const MARGIN: f32 = 8.0;
/// An icon before a row's label.
const ICON: f32 = 16.0;

/// Where an open menu has the keyboard.
const KEYBOARD_CONTEXT: &str = "CateMenu";

/// What a row's handler gets, so `Context::listener` can make one.
pub(in crate::native_ui) struct Picked;

type Pick = Rc<dyn Fn(&Picked, &mut Window, &mut App)>;

enum Does {
    Pick(Pick),
    Open(Vec<Vec<MenuRow>>),
    /// Text between the rows, which no key or pointer reaches.
    Note,
    /// Content with controls of its own, which keep their keys.
    Control(Rc<Draw>),
}

type Draw = dyn Fn(&mut Window, &mut App) -> AnyElement;

pub(in crate::native_ui) struct MenuRow {
    id: SharedString,
    label: SharedString,
    /// The accessible name, where the label alone is not one.
    name: Option<SharedString>,
    enabled: bool,
    /// Of a row that turns something on or off.
    checked: Option<bool>,
    icon: Option<RowIcon>,
    keys: Option<Keys>,
    does: Does,
}

#[derive(Clone)]
pub(in crate::native_ui) enum RowIcon {
    Glyph(Glyph),
    Image(Arc<Image>),
}

impl RowIcon {
    fn draw(&self) -> AnyElement {
        match self {
            Self::Glyph(glyph) => icon(*glyph).size(ui_px(ICON)).into_any_element(),
            Self::Image(image) => img(Arc::clone(image))
                .size(ui_px(ICON))
                .flex_none()
                .into_any_element(),
        }
    }
}

impl MenuRow {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        pick: impl Fn(&Picked, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::of(id.into(), label.into(), Does::Pick(Rc::new(pick)))
    }

    /// A line of text, such as the heading of a group.
    pub fn note(label: impl Into<SharedString>) -> Self {
        let label: SharedString = label.into();
        Self::of(label.clone(), label, Does::Note).enabled(false)
    }

    /// What `draw` returns, such as a stepper or text fields. The list's keys
    /// pass it by, and using it leaves the menu open.
    pub fn control(
        id: impl Into<SharedString>,
        draw: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        let id: SharedString = id.into();
        Self::of(id.clone(), id, Does::Control(Rc::new(draw))).enabled(false)
    }

    fn of(id: SharedString, label: SharedString, does: Does) -> Self {
        Self {
            id,
            label,
            name: None,
            enabled: true,
            checked: None,
            icon: None,
            keys: None,
            does,
        }
    }

    pub fn submenu(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        groups: Vec<Vec<MenuRow>>,
    ) -> Self {
        let enabled = groups.iter().any(|group| !group.is_empty());
        Self::of(id.into(), label.into(), Does::Open(groups)).enabled(enabled)
    }

    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn icon(mut self, icon: RowIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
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

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native_ui) enum At {
    Pointer(Point<Pixels>),
    /// Under this button, lined up with its right edge. Opening it again
    /// closes the menu.
    Button(Bounds<Pixels>),
    /// The same, lined up with its left edge.
    ButtonStart(Bounds<Pixels>),
    /// The card that slides out of the bar this button is on.
    Bar(Bar),
    /// To the left of this button, lined up with its bottom, and at least
    /// this wide.
    Left(Bounds<Pixels>, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native_ui) struct Bar {
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    pub button: Bounds<Pixels>,
    /// The rows are icons side by side, which Left and Right move through. The
    /// first one is active.
    pub in_row: bool,
}

impl At {
    /// Menus are drawn by the window's root, whatever scale opened them.
    fn in_window(self, window: &Window) -> Self {
        match self {
            Self::Pointer(at) => Self::Pointer(super::in_window(at, window)),
            Self::Button(button) => Self::Button(super::area_in_window(button, window)),
            Self::ButtonStart(button) => Self::ButtonStart(super::area_in_window(button, window)),
            Self::Left(button, width) => Self::Left(super::area_in_window(button, window), width),
            Self::Bar(bar) => Self::Bar(bar),
        }
    }

    fn button(&self) -> Option<&Bounds<Pixels>> {
        match self {
            Self::Pointer(_) => None,
            Self::Button(button)
            | Self::ButtonStart(button)
            | Self::Left(button, _)
            | Self::Bar(Bar { button, .. }) => Some(button),
        }
    }
}

type Rows = dyn Fn(&mut Window, &mut App) -> Vec<Vec<MenuRow>>;

/// A button that opens a menu under itself (Electron `MenuButton`).
#[derive(IntoElement)]
pub(in crate::native_ui) struct MenuButton {
    button: StyledButton,
    id: SharedString,
    label: SharedString,
    at: fn(Bounds<Pixels>) -> At,
    rows: Rc<Rows>,
    disabled: bool,
    /// It shows one of its rows, the checked one.
    select: bool,
}

impl MenuButton {
    /// The menu `id`, unique in the window, named `label`. Its rows are made
    /// when it opens.
    pub fn new(
        button: StyledButton,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        rows: impl Fn(&mut Window, &mut App) -> Vec<Vec<MenuRow>> + 'static,
    ) -> Self {
        Self {
            button,
            id: id.into(),
            label: label.into(),
            at: At::Button,
            rows: Rc::new(rows),
            disabled: false,
            select: false,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Lines the menu up with the button's left edge.
    pub fn start(mut self) -> Self {
        self.at = At::ButtonStart;
        self
    }
}

/// A button that shows a setting's value and lists the `options` under itself.
/// `shown` is what it says now; the option equal to `current` is marked and
/// active when the list opens.
pub(in crate::native_ui) fn select<T: Clone + PartialEq + 'static>(
    id: &'static str,
    name: impl Into<SharedString>,
    shown: impl Into<SharedString>,
    current: T,
    options: Vec<(T, SharedString)>,
    pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> MenuButton {
    let name = name.into();
    let button = button(id, shown)
        .accessibility_label(name.clone())
        .child(icon(Glyph::ChevronDown).xsmall());
    let pick = Rc::new(pick);
    let mut select = MenuButton::new(button, format!("{id}-menu"), name, move |_, _| {
        let rows = options.iter().enumerate().map(|(index, (value, label))| {
            let (value, pick) = (value.clone(), Rc::clone(&pick));
            let checked = value == current;
            MenuRow::new(
                format!("{id}-{index}"),
                label.clone(),
                move |_, window, cx| pick(value.clone(), window, cx),
            )
            .checked(checked)
        });
        vec![rows.collect()]
    })
    .start();
    select.select = true;
    select
}

impl RenderOnce for MenuButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = menu_shows(&self.id, window, cx);
        let place = Rc::new(Cell::new(Bounds::default()));
        let drawn = Rc::clone(&place);
        let (disabled, select) = (self.disabled, self.select);
        let button = self
            .button
            .disabled(disabled)
            .when(open, |button| button.selected(true));
        let press = Rc::new(move |window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            if disabled {
                return;
            }
            let menu = Menu {
                id: self.id.clone(),
                label: self.label.clone(),
                groups: (self.rows)(window, cx),
                at: (self.at)(place.get()),
            };
            open_menu(menu, None, select, window, cx);
        });
        let down = Rc::clone(&press);
        div()
            .relative()
            .when(select, |button| {
                button.on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "down" && !event.keystroke.modifiers.modified() {
                        down(window, cx);
                    }
                })
            })
            .child(on_press(button, move |window, cx| press(window, cx)))
            .child(
                canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
    }
}

/// What to do when the pointer comes over a menu or leaves it.
type Hover = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The open menu of each window, and the one that slides back into its bar.
#[derive(Default)]
struct OpenMenus {
    open: BTreeMap<WindowId, Open>,
    leaving: BTreeMap<WindowId, Open>,
}

impl Global for OpenMenus {}

struct Open {
    list: Entity<MenuList>,
    at: At,
    /// What had the keyboard before.
    before: Option<FocusHandle>,
    slide: Slide,
}

pub(in crate::native_ui) fn install_menus(cx: &mut App) {
    cx.set_global(OpenMenus::default());
    // The list handles Tab itself, before the window moves the keyboard on.
    cx.bind_keys(
        ["tab", "shift-tab"].map(|key| KeyBinding::new(key, NoAction {}, Some(KEYBOARD_CONTEXT))),
    );
    cx.on_window_closed(|cx, closed| {
        let menus = cx.global_mut::<OpenMenus>();
        menus.open.remove(&closed);
        menus.leaving.remove(&closed);
    })
    .detach();
    super::tip::install(cx);
}

/// Opens `menu` in this window in place of the one open there.
pub(in crate::native_ui) fn show_menu(menu: Menu, window: &mut Window, cx: &mut App) {
    open_menu(menu, None, false, window, cx);
}

/// Like `show_menu`, for a list of choices: the checked row is active.
pub(in crate::native_ui) fn show_choices(menu: Menu, window: &mut Window, cx: &mut App) {
    open_menu(menu, None, true, window, cx);
}

/// Like `show_menu`, for a flyout that closes again once the pointer has left
/// it and its button.
pub(in crate::native_ui) fn show_flyout(
    menu: Menu,
    hover: impl Fn(bool, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open_menu(menu, Some(Rc::new(hover)), false, window, cx);
}

fn open_menu(menu: Menu, hover: Option<Hover>, select: bool, window: &mut Window, cx: &mut App) {
    let at = menu.at.in_window(window);
    let toggled = at.button().is_some() && open_in(window, cx).is_some_and(|open| open.at == at);
    close_menu(window, cx);
    if toggled || menu.groups.iter().all(Vec::is_empty) {
        return;
    }
    let before = window.focused(cx);
    let list = cx.new(|cx| {
        let mut list = MenuList::new(menu.id, menu.label, menu.groups, window, cx);
        list.hover = hover;
        list.attached = matches!(at, At::Bar(_));
        list.in_row = matches!(&at, At::Bar(bar) if bar.in_row);
        if let At::Left(_, width) = at {
            list.min_width = width;
        }
        if list.in_row {
            list.nav.active = list.rows.iter().position(|row| row.enabled);
        }
        if select {
            list.max_height = Some(SELECT_HEIGHT);
            let current = list.rows.iter().position(|row| row.checked == Some(true));
            list.nav.active = current.or(Some(0));
            list.show_active();
        }
        list
    });
    list.read(cx).focus.clone().focus(window, cx);
    let open = Open {
        list,
        at,
        before,
        slide: Slide::opening(),
    };
    let id = window.window_handle().window_id();
    cx.global_mut::<OpenMenus>().open.insert(id, open);
    window.refresh();
}

/// Closes this window's menu and gives the keyboard back; false when none
/// is open.
pub(in crate::native_ui) fn close_menu(window: &mut Window, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    let Some(mut open) = cx.global_mut::<OpenMenus>().open.remove(&id) else {
        return false;
    };
    if let Some(before) = open.before.take()
        && (open.list.read(cx).has_focus(window, cx) || window.focused(cx).is_none())
    {
        before.focus(window, cx);
    }
    if matches!(open.at, At::Bar(_)) {
        open.slide = Slide::closing();
        cx.global_mut::<OpenMenus>().leaving.insert(id, open);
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
        .open
        .get(&window.window_handle().window_id())
}

pub(in crate::native_ui) fn menu_open(window: &Window, cx: &App) -> bool {
    open_in(window, cx).is_some()
}

/// Whether the menu open in this window is the one called `id`.
pub(in crate::native_ui) fn menu_shows(id: &str, window: &Window, cx: &App) -> bool {
    open_in(window, cx).is_some_and(|open| open.list.read(cx).id == id)
}

/// Whether the open menu is drawn at this point of the window.
pub(in crate::native_ui) fn menu_covers(at: Point<Pixels>, window: &Window, cx: &App) -> bool {
    open_in(window, cx).is_some_and(|open| open.list.read(cx).covers(at, cx))
}

/// The active row of the menu `id`, in whichever window has it open.
pub(in crate::native_ui) fn active_row(id: &str, cx: &App) -> Option<Option<SharedString>> {
    let menus = cx.try_global::<OpenMenus>()?.open.values();
    let mut lists = menus.map(|open| open.list.read(cx));
    let list = lists.find(|list| list.id == id)?;
    Some(list.nav.active.map(|index| list.rows[index].id.clone()))
}

/// Replaces what the menu `id` offers while it is open; the active row stays
/// the active one.
pub(in crate::native_ui) fn update_menu(
    id: &str,
    groups: Vec<Vec<MenuRow>>,
    window: &Window,
    cx: &mut App,
) {
    let list = open_in(window, cx).map(|open| open.list.clone());
    let Some(list) = list.filter(|list| list.read(cx).id == id) else {
        return;
    };
    list.update(cx, |list, cx| list.replace(groups, cx));
}

/// The open menu and the hover label, drawn by the window's root over
/// everything else.
pub(in crate::native_ui) fn top_layer(window: &mut Window, cx: &mut App) -> AnyElement {
    let id = window.window_handle().window_id();
    let gone = |open: &Open| open.slide.gone(cx);
    if cx
        .try_global::<OpenMenus>()
        .and_then(|menus| menus.leaving.get(&id))
        .is_some_and(gone)
    {
        cx.global_mut::<OpenMenus>().leaving.remove(&id);
    }
    let menus = cx.try_global::<OpenMenus>();
    let drawn: Vec<_> = menus
        .into_iter()
        .flat_map(|menus| [menus.leaving.get(&id), menus.open.get(&id)])
        .flatten()
        .map(|open| draw(open, cx))
        .collect();
    div()
        .absolute()
        .children(drawn)
        .child(tip_layer(window, cx))
        .into_any_element()
}

fn draw(open: &Open, cx: &App) -> AnyElement {
    let list = open.list.clone();
    let (position, anchor) = match open.at.clone() {
        At::Pointer(at) => (at, Anchor::TopLeft),
        At::Button(button) => (
            point(button.right(), button.bottom() + px(4.0)),
            Anchor::TopRight,
        ),
        At::ButtonStart(button) => (
            point(button.left(), button.bottom() + px(4.0)),
            Anchor::TopLeft,
        ),
        At::Bar(bar) => return attached(move || bar.bounds.get(), open.slide, list, cx),
        At::Left(button, _) => return beside(move || button, list),
    };
    deferred(
        anchored()
            .anchor(anchor)
            .position(position)
            .snap_to_window_with_margin(px(MARGIN))
            .child(list),
    )
    .with_priority(2)
    .into_any_element()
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
    hover: Option<Hover>,
    /// The card of a bar frames it.
    attached: bool,
    /// Its rows are icons side by side.
    in_row: bool,
    min_width: f32,
    max_height: Option<f32>,
    scroll: ScrollHandle,
    _leaves: Subscription,
}

/// The rows of `groups` in one list, and where each group after the first
/// starts.
fn joined(groups: Vec<Vec<MenuRow>>) -> (Vec<MenuRow>, Vec<usize>) {
    let (mut rows, mut starts) = (Vec::new(), Vec::new());
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !rows.is_empty() {
            starts.push(rows.len());
        }
        rows.extend(group);
    }
    (rows, starts)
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
        let (rows, starts) = joined(groups);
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
            hover: None,
            attached: false,
            in_row: false,
            min_width: MIN_WIDTH,
            max_height: None,
            scroll: ScrollHandle::new(),
            _leaves: leaves,
        }
    }

    fn replace(&mut self, groups: Vec<Vec<MenuRow>>, cx: &mut Context<Self>) {
        let seen = |list: &Self| {
            let rows = list.rows.iter();
            rows.map(|row| (row.id.clone(), row.label.clone(), row.enabled, row.checked))
                .collect::<Vec<_>>()
        };
        let before = seen(self);
        let place = self.nav.active;
        let active = self.nav.active.map(|index| self.rows[index].id.clone());
        self.close_sub(cx);
        (self.rows, self.starts) = joined(groups);
        self.nav.active =
            active.and_then(|id| self.rows.iter().position(|row| row.enabled && row.id == id));
        // A row of icons keeps its place instead, so that agents which appear
        // before the active one become active.
        if self.in_row {
            self.nav.active = place.and_then(|place| {
                let mut rows = self.rows.iter().enumerate();
                rows.find(|(index, row)| *index >= place && row.enabled)
                    .map(|(index, _)| index)
            });
        }
        // This also runs while the window draws, which must not ask for
        // another frame each time.
        if seen(self) != before {
            cx.notify();
        }
    }

    fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
            || self
                .sub
                .as_ref()
                .is_some_and(|(_, sub)| sub.read(cx).has_focus(window, cx))
    }

    /// Whether a field in one of its rows has the keyboard.
    fn types(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx) && !self.focus.is_focused(window)
    }

    /// Scrolls the active row into view. The list's children are its bounds,
    /// then the rows with a line before each group.
    fn show_active(&self) {
        if let Some(active) = self.nav.active {
            let lines = self.starts.iter().filter(|start| **start <= active).count();
            self.scroll.scroll_to_item(1 + active + lines);
        }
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
        let closes = matches!(event.keystroke.key.as_str(), "escape" | "tab");
        // A field in a row keeps its other keys.
        if !closes && !self.focus.is_focused(window) {
            return;
        }
        cx.stop_propagation();
        if closes {
            let root = open_in(window, cx).map(|open| open.list.entity_id());
            if let Some(root) = root {
                close_later(root, window, cx);
            }
            return;
        }
        let enabled: Vec<_> = self.rows.iter().map(|row| row.enabled).collect();
        let mut keystroke = event.keystroke.clone();
        if self.in_row {
            keystroke.key = match keystroke.key.as_str() {
                "left" => "up".into(),
                "right" => "down".into(),
                "home" | "end" | "enter" => keystroke.key,
                _ => return,
            };
        }
        match self.nav.key(&keystroke, &enabled) {
            Some(ListKey::Moved) => {
                self.close_sub(cx);
                self.show_active();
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
            if self.starts.contains(&index) && !self.in_row {
                rows.push(
                    div()
                        .flex_none()
                        .h(px(1.0))
                        .my_1()
                        .bg(theme.border_subtle)
                        .into_any_element(),
                );
            }
            if matches!(row.does, Does::Note) {
                rows.push(
                    div()
                        .id(row.id.clone())
                        .role(Role::Label)
                        .aria_label(row.label.clone())
                        .flex_none()
                        .px_2()
                        .py_0p5()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.text_muted)
                        .child(row.label.clone())
                        .into_any_element(),
                );
                continue;
            }
            if let Does::Control(draw) = &row.does {
                let draw = Rc::clone(draw);
                rows.push(
                    div()
                        .id(row.id.clone())
                        .flex_none()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme.text_primary)
                        .child(draw(window, cx))
                        .into_any_element(),
                );
                continue;
            }
            let enabled = row.enabled;
            let opens = matches!(row.does, Does::Open(_));
            let sub = self
                .sub
                .as_ref()
                .filter(|(open, _)| *open == index)
                .map(|(_, sub)| sub.clone());
            let keys = row.keys.as_ref().and_then(|keys| keys.label(cx));
            rows.push(
                // A button, so that a row that is off says so; the keyboard
                // stays with the list.
                Button::new(row.id.clone())
                    .focusable(false)
                    .disabled(!enabled)
                    .role(match row.checked {
                        Some(_) => Role::MenuItemCheckBox,
                        None => Role::MenuItem,
                    })
                    .accessibility_label(row.name.clone().unwrap_or_else(|| row.label.clone()))
                    .when(opens, |row| row.aria_expanded(sub.is_some()))
                    .when_some(row.checked, |row, checked| {
                        row.aria_toggled(Toggled::from(checked))
                    })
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
                    .children(row.icon.as_ref().map(RowIcon::draw))
                    .map(|cell| {
                        if !self.in_row || row.icon.is_none() {
                            return cell.child(div().flex_1().truncate().child(row.label.clone()));
                        }
                        let name = row.name.clone().unwrap_or_else(|| row.label.clone());
                        cell.w(ui_px(ROW_HEIGHT))
                            .justify_center()
                            .tip(Tip::new(name).top())
                    })
                    .when(row.checked == Some(true), |row| {
                        row.child(icon(Glyph::Check).xsmall())
                    })
                    .children(
                        keys.map(|keys| div().flex_none().text_color(theme.text_muted).child(keys)),
                    )
                    .when(opens, |row| {
                        row.child(div().flex_none().text_color(theme.text_muted).child("›"))
                    })
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .on_mouse_move(cx.listener(move |list, _, window, cx| {
                                if list.nav.active == Some(index)
                                    || list
                                        .sub
                                        .as_ref()
                                        .is_some_and(|(_, sub)| sub.read(cx).types(window, cx))
                                {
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
            .key_context(KEYBOARD_CONTEXT)
            .on_key_down(cx.listener(Self::key))
            .max_h(window.viewport_size().height - px(2.0 * MARGIN))
            .when_some(self.max_height, |list, height| list.max_h(ui_px(height)))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .occlude()
            .flex()
            .when(!self.in_row, |list| list.flex_col())
            .when(self.in_row, |list| list.justify_center())
            .p_1()
            .map(|list| {
                if self.attached {
                    return list.w_full();
                }
                list.min_w(ui_px(self.min_width))
                    .max_w(ui_px(MAX_WIDTH))
                    .rounded(ui_px(8.0))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.surface[1])
                    .shadow_lg()
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .when_some(self.hover.clone(), |list, hover| {
                list.on_hover(move |over, window, cx| hover(*over, window, cx))
            })
            .when(self.parent.is_none(), |list| {
                list.on_mouse_down_out(cx.listener(|list, event: &MouseDownEvent, window, cx| {
                    // Its own button closes it with the click.
                    let on_button = open_in(window, cx)
                        .and_then(|open| open.at.button())
                        .is_some_and(|button| button.contains(&event.position));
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

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    /// Every `parts[0] + parts[1]` in the code of `folder` that `allowed`
    /// does not name. The parts keep this file out of what it finds.
    fn uses(folder: &Path, parts: &[(&str, &str)], allowed: &str, found: &mut Vec<String>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                uses(&path, parts, allowed, found);
            } else if path.extension().is_some_and(|kind| kind == "rs")
                && (allowed.is_empty() || !path.ends_with(allowed))
            {
                let code = fs::read_to_string(&path).unwrap();
                for (first, last) in parts {
                    let word = [*first, *last].concat();
                    if code.contains(&word) {
                        found.push(format!("{}: {word}", path.display()));
                    }
                }
            }
        }
    }

    fn found(parts: &[(&str, &str)], allowed: &str) -> Vec<String> {
        let mut found = Vec::new();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        uses(&source, parts, allowed, &mut found);
        found
    }

    #[test]
    fn every_menu_is_cates_own_and_none_is_the_ui_librarys() {
        let library = [
            ("dropdown_", "menu"),
            ("Popup", "Menu"),
            (".context_", "menu"),
            ("Native", "Menu"),
        ];
        let found = found(&library, "");
        assert!(found.is_empty(), "use show_menu or select: {found:#?}");
    }

    #[test]
    fn every_hover_label_is_cates_own_and_none_is_the_ui_librarys() {
        let library = [
            (".tool", "tip("),
            ("tooltip::", "Tooltip"),
            ("hoverable_", "tooltip"),
            ("managed_", "tooltip"),
            ("tooltip_", "with_action"),
        ];
        let found = found(&library, "design/tip.rs");
        assert!(found.is_empty(), "use tip: {found:#?}");
    }
}
