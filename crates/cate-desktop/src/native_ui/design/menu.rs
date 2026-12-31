//! The window's one menu (Electron `ContextMenu` and `Menu`), at the pointer
//! or beside the button that opened it. Every row has the same keys: Up and
//! Down move, Home and End jump, Enter picks, 1 to 9 pick a row, Right opens
//! a submenu, a group or a view, Left leaves it, Escape and Tab close. The
//! digits show while the list has the keyboard. A row names the action it
//! runs to show that action's current key. An open menu takes new content
//! through `update_menu`. A window root draws `layer`. `select` is the button
//! of a setting with a list of values (Electron `DropdownSelect`).
//!
//! `MenuList` is the list itself. A card or a view that is no window menu
//! draws one of its own, with `MenuList::embedded`.

use super::{
    ActiveCateTheme, Glyph,
    flyout::{Glide, Slide, attached, beside, popup_height},
    icon, icon_button, kbd,
    keys::Keys,
    list_nav::{ListKey, ListNav, digit_of},
    metrics::ROW_HEIGHT,
    tip::{Tip, Tipped, tip_layer},
    ui_px,
};
use crate::native_ui::{StatefulButton, on_press};
use gpui_kit::{
    AccessibleAction, Action, Anchor, Animation, AnimationExt, AnyElement, AnyView, App, Bounds,
    BoxShadow, Context, Entity, EntityId, FocusHandle, Focusable, Global, Image, KeyBinding,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, NoAction, Pixels, Point, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement, Subscription, Task, Toggled, Window,
    WindowId, anchored,
    base::animation::cubic_bezier,
    base::{Button, Disableable, Selectable},
    canvas,
    component::{
        Sizable,
        button::{Button as StyledButton, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputState, Paste},
        spinner::Spinner,
    },
    deferred, div, img, point,
    prelude::*,
    px, radians, relative,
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
    /// Turns something on or off, which leaves the menu open.
    Switch(bool, Pick),
    Open(Vec<Vec<MenuRow>>),
    /// Shows or hides rows of its own under itself, here while they are
    /// hidden.
    Group {
        open: bool,
        rows: Vec<MenuRow>,
    },
    /// Turns into this, in place.
    View(View),
    /// The field that typing on the list goes to.
    Field(Entity<InputState>),
    /// Text between the rows, which no key or pointer reaches.
    Note,
    /// Content with controls of its own, which keep their keys.
    Control(Rc<Draw>),
    /// Its keys open its own menu under it, which is where it was drawn. A
    /// click does nothing: the row is there to be dragged.
    Own(Rc<Cell<Bounds<Pixels>>>),
}

type Draw = dyn Fn(&mut Window, &mut App) -> AnyElement;
type Press = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// What a row turns into (Electron `ActionBarView`). It gets the keyboard
/// where its focus handle is.
pub(in crate::native_ui) trait MenuView: Render + Focusable {
    /// Work with several steps has the menu to itself and stays when the
    /// pointer leaves it.
    fn pinned(&self) -> bool {
        false
    }
}

#[derive(Clone)]
struct View {
    draw: AnyView,
    focus: Rc<dyn Fn(&App) -> FocusHandle>,
    pinned: Rc<dyn Fn(&App) -> bool>,
}

pub(in crate::native_ui) struct MenuRow {
    id: SharedString,
    label: SharedString,
    /// The accessible name, where the label alone is not one.
    name: Option<SharedString>,
    enabled: bool,
    /// Of a row that turns something on or off.
    checked: Option<bool>,
    icon: Option<RowIcon>,
    /// Its glyph is small and muted.
    quiet: bool,
    /// Quiet text at its end.
    hint: Option<SharedString>,
    keys: Option<Keys>,
    does: Does,
    /// What a right click offers, and the "…" of a group.
    menu: Option<Rc<Rows>>,
    /// Its menu has no "…" button.
    bare: bool,
    /// A press may drag it out of the menu.
    drag: Option<Press>,
    /// Muted text after the label, which gives way first.
    beside: Option<SharedString>,
    /// What it says at its end, and whether that is something wrong.
    state: Option<(SharedString, bool)>,
    /// Work that runs on it.
    busy: Option<SharedString>,
    tip: Option<Tip>,
    /// What it draws at its end while the pointer is on it, or in a field.
    controls: Option<Rc<Draw>>,
    /// Under the rows that scroll.
    stays: bool,
    /// The first of its group, with a line above it.
    line: bool,
    /// In how many open groups it is.
    depth: usize,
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
            quiet: false,
            hint: None,
            keys: None,
            does,
            menu: None,
            drag: None,
            beside: None,
            state: None,
            busy: None,
            tip: None,
            controls: None,
            stays: false,
            bare: false,
            line: false,
            depth: 0,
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

    /// Draws the row's glyph small and muted.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    pub fn icon(mut self, icon: RowIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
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

impl MenuRow {
    #[allow(dead_code, reason = "only the sample menus use it so far")]
    /// A row that is a switch. `flip` changes what it stands for; the menu
    /// stays open and learns of it through `update_menu`.
    pub fn switch(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        on: bool,
        flip: impl Fn(&Picked, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::of(id.into(), label.into(), Does::Switch(on, Rc::new(flip)))
    }

    /// A row that opens and closes `rows` under itself. `open` is how it
    /// starts; after that the list remembers what was opened, by id.
    pub fn group(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        open: bool,
        rows: Vec<MenuRow>,
    ) -> Self {
        Self::of(id.into(), label.into(), Does::Group { open, rows })
    }

    /// A row that turns into `view` in place, on rest or when picked.
    pub fn view<V: MenuView>(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        view: &Entity<V>,
    ) -> Self {
        let (focus, pinned) = (view.clone(), view.clone());
        let view = View {
            draw: view.clone().into(),
            focus: Rc::new(move |cx| focus.focus_handle(cx)),
            pinned: Rc::new(move |cx| pinned.read(cx).pinned()),
        };
        Self::of(id.into(), label.into(), Does::View(view))
    }

    /// A text field. The list keeps the keyboard, so its digits work; typing
    /// and pasting on it go to the field, from which Up and Down come back.
    pub fn field(label: impl Into<SharedString>, input: &Entity<InputState>) -> Self {
        let label: SharedString = label.into();
        Self::of(label.clone(), label, Does::Field(input.clone())).enabled(false)
    }

    /// Its own menu, on a right click. A group also shows a "…" for it.
    pub fn menu(
        mut self,
        rows: impl Fn(&mut Window, &mut App) -> Vec<Vec<MenuRow>> + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(rows));
        self
    }

    /// Its menu opens on a right click or the menu key only: no "…" takes
    /// room in the row.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// The row can be dragged out of the menu, which `press` prepares for.
    pub fn drag(
        mut self,
        press: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.drag = Some(Rc::new(press));
        self
    }

    /// A row to drag out of the menu, which its keys open the `menu` of.
    pub fn handle(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self::of(id.into(), label.into(), Does::Own(Rc::default()))
    }

    pub fn beside(mut self, text: Option<impl Into<SharedString>>) -> Self {
        self.beside = text.map(Into::into);
        self
    }

    pub fn state(mut self, text: impl Into<SharedString>, wrong: bool) -> Self {
        self.state = Some((text.into(), wrong));
        self
    }

    /// Shows that something named `work` runs on it.
    pub fn busy(mut self, work: Option<impl Into<SharedString>>) -> Self {
        self.busy = work.map(Into::into);
        self
    }

    pub fn tipped(mut self, tip: impl Into<Tip>) -> Self {
        self.tip = Some(tip.into()).filter(|tip| !tip.text().is_empty());
        self
    }

    /// What `draw` returns at its end: on a field always, on another row
    /// while the pointer is on it.
    pub fn controls(
        mut self,
        draw: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.controls = Some(Rc::new(draw));
        self
    }

    /// Keeps this one of the last rows in view while the others scroll.
    pub fn stays(mut self) -> Self {
        self.stays = true;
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
    /// It is in a menu, which stays under its own.
    over: bool,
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
            over: false,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Of a button in a menu: its own opens over that one.
    pub fn over(mut self) -> Self {
        self.over = true;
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
    // Legacy `Select`: a 28 high field, at least 120 wide, with its chevron
    // at the far end.
    let button = StyledButton::new(id)
        .small()
        .border(crate::native_ui::design::HAIRLINE)
        .h(ui_px(28.0))
        .min_w(ui_px(120.0))
        .accessibility_label(name.clone())
        .child(
            div()
                .w_full()
                .min_w(ui_px(102.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(shown.into())
                .child(icon(Glyph::ChevronDown).xsmall()),
        );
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
        let (disabled, select, over) = (self.disabled, self.select, self.over);
        let button = self
            .button
            // Legacy `Select`: a raised field with the subtle border.
            .when(select, |button| {
                let theme = &cx.cate().app;
                button
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(theme.surface[5])
                            .foreground(theme.text_primary)
                            .hover(theme.surface[5])
                            .active(theme.surface[5]),
                    )
                    .border_color(theme.border_subtle)
            })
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
            if over {
                show_over(menu, window, cx);
            } else {
                open_menu(menu, None, select, window, cx);
            }
        });
        let down = Rc::clone(&press);
        // Legacy `Select`: its border turns strong under the pointer.
        let strong = cx.cate().app.border_strong;
        let edge = select.then(|| {
            div()
                .absolute()
                .inset_0()
                .rounded_md()
                .border(crate::native_ui::design::HAIRLINE)
                .border_color(gpui_kit::transparent_black())
                .group_hover("menu-select", move |edge| edge.border_color(strong))
        });
        div()
            .relative()
            .group("menu-select")
            .when(select, |button| {
                button.on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "down" && !event.keystroke.modifiers.modified() {
                        down(window, cx);
                    }
                })
            })
            .child(on_press(button, move |window, cx| press(window, cx)))
            .children(edge)
            .child(
                canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
    }
}

/// What to do when the pointer comes over a menu or leaves it.
type Hover = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The open menus of each window, each opened from a row or a button of the
/// one before it, and the one that slides back into its bar.
#[derive(Default)]
struct OpenMenus {
    open: BTreeMap<WindowId, Vec<Open>>,
    leaving: BTreeMap<WindowId, Open>,
}

impl Global for OpenMenus {}

struct Open {
    list: Entity<MenuList>,
    /// The list's own, known also while it is being updated.
    id: SharedString,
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

/// Opens `menu` over the one it was asked for in, which stays.
fn show_over(menu: Menu, window: &mut Window, cx: &mut App) {
    let at = menu.at.clone().in_window(window);
    let toggled = open_in(window, cx).is_some_and(|open| at.button().is_some() && open.at == at);
    if toggled {
        close_menu(window, cx);
    } else if menu.groups.iter().any(|group| !group.is_empty()) {
        push_menu(menu, at, None, false, window, cx);
    }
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
    let at = menu.at.clone().in_window(window);
    let toggled = at.button().is_some() && open_in(window, cx).is_some_and(|open| open.at == at);
    while close_menu(window, cx) {}
    if toggled || menu.groups.iter().all(Vec::is_empty) {
        return;
    }
    push_menu(menu, at, hover, select, window, cx);
}

fn push_menu(
    menu: Menu,
    at: At,
    hover: Option<Hover>,
    select: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let before = window.focused(cx);
    let list = cx.new(|cx| {
        let mut list = MenuList::new(menu.id, menu.label, menu.groups, window, cx);
        list.hover = hover;
        list.framed = !matches!(at, At::Bar(_));
        list.room = match &at {
            At::Bar(_) => Some(Room::OverBar),
            At::Left(button, _) => Some(Room::Beside(*button)),
            _ => None,
        };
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
        id: list.read(cx).id.clone(),
        list,
        at,
        before,
        slide: Slide::opening(),
    };
    let id = window.window_handle().window_id();
    let menus = &mut cx.global_mut::<OpenMenus>().open;
    menus.entry(id).or_default().push(open);
    window.refresh();
}

/// Closes this window's topmost menu and gives the keyboard back; false when
/// none is open.
pub(in crate::native_ui) fn close_menu(window: &mut Window, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    let menus = cx.global_mut::<OpenMenus>().open.get_mut(&id);
    let Some(mut open) = menus.and_then(Vec::pop) else {
        return false;
    };
    if let Some(before) = open.before.take()
        && (open.list.read(cx).has_focus(window, cx) || window.focused(cx).is_none())
    {
        before.focus(window, cx);
    }
    // A field in it learns that it lost the keyboard when the next frame is
    // drawn, and saves what was typed.
    let list = open.list.clone();
    window.on_next_frame(move |window, _| window.on_next_frame(move |_, _| drop(list)));
    if matches!(open.at, At::Bar(_)) {
        open.slide = Slide::closing();
        cx.global_mut::<OpenMenus>().leaving.insert(id, open);
    }
    window.refresh();
    true
}

/// Closes the menu `list`, and those opened from it, once its own handler is
/// done, unless another one opened meanwhile (a right-click elsewhere).
fn close_later(list: EntityId, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        let is = |open: &Open| open.list.entity_id() == list;
        while all_in(window, cx).iter().any(is) && close_menu(window, cx) {}
    });
}

/// Closes the menu called `id` with those opened from it.
pub(in crate::native_ui) fn close_menu_called(id: &str, window: &mut Window, cx: &mut App) {
    while menu_shows(id, window, cx) && close_menu(window, cx) {}
}

fn open_in<'a>(window: &Window, cx: &'a App) -> Option<&'a Open> {
    all_in(window, cx).last()
}

fn all_in<'a>(window: &Window, cx: &'a App) -> &'a [Open] {
    let menus = cx.try_global::<OpenMenus>();
    let menus = menus.and_then(|menus| menus.open.get(&window.window_handle().window_id()));
    menus.map_or(&[], Vec::as_slice)
}

/// Whether a menu lies over another one that it was opened from.
pub(in crate::native_ui) fn menu_over_menu(window: &Window, cx: &App) -> bool {
    all_in(window, cx).len() > 1
}

pub(in crate::native_ui) fn menu_open(window: &Window, cx: &App) -> bool {
    open_in(window, cx).is_some()
}

/// Whether the menu called `id` is open in this window.
pub(in crate::native_ui) fn menu_shows(id: &str, window: &Window, cx: &App) -> bool {
    let mut open = all_in(window, cx).iter();
    open.any(|open| open.id == id)
}

/// Whether an open menu is drawn at this point of the window.
pub(in crate::native_ui) fn menu_covers(at: Point<Pixels>, window: &Window, cx: &App) -> bool {
    let mut open = all_in(window, cx).iter();
    open.any(|open| open.list.read(cx).covers(at, cx))
}

/// The active row of the menu `id`, in whichever window has it open.
pub(in crate::native_ui) fn active_row(id: &str, cx: &App) -> Option<Option<SharedString>> {
    let menus = cx.try_global::<OpenMenus>()?.open.values().flatten();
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
    let mut open = all_in(window, cx).iter();
    let Some(list) = open
        .find(|open| open.id == id)
        .map(|open| open.list.clone())
    else {
        return;
    };
    list.update(cx, |list, cx| list.replace(groups, window, cx));
}

/// Turns row `row` of the menu `id` into its view.
pub(in crate::native_ui) fn show_menu_view(
    id: &str,
    row: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let mut open = all_in(window, cx).iter();
    if let Some(list) = open
        .find(|open| open.id == id)
        .map(|open| open.list.clone())
    {
        list.update(cx, |list, cx| list.show_view(Some(row.into()), window, cx));
    }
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
        .flat_map(|menus| {
            let leaving = menus.leaving.get(&id).into_iter();
            leaving.chain(menus.open.get(&id).into_iter().flatten())
        })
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

/// Icons and marks before a row's label that say what it does.
const SMALL_ICON: f32 = 12.0;
/// Legacy's menu text, and the arrow and check beside it.
const ROW_TEXT: f32 = 13.0;
const ROW_MARK: f32 = 13.0;
/// Legacy `.cate-stagger`: a cell of a row of icons rises and fades in, each
/// a moment after the one before.
fn rise_in(index: usize, cell: AnyElement) -> AnyElement {
    const RISE: f32 = 240.0;
    let delay = 70.0 + 30.0 * index.min(4) as f32;
    let total = delay + RISE;
    div()
        .relative()
        .child(cell)
        .with_animation(
            ("menu-cell-in", index),
            Animation::new(std::time::Duration::from_millis(total as u64)),
            move |cell, done| {
                let passed = ((done * total - delay) / RISE).clamp(0.0, 1.0);
                let risen = cubic_bezier(0.2, 0.8, 0.2, 1.0)(passed);
                cell.opacity(risen).top(ui_px(6.0 * (1.0 - risen)))
            },
        )
        .into_any_element()
}
/// The room for a digit at the end of a row.
const DIGIT: f32 = 18.0;
/// The key contexts of text fields.
const FIELD_CONTEXT: &str = "Input";

/// How high a popup of the toolbar may get.
#[derive(Clone, Copy)]
enum Room {
    OverBar,
    Beside(Bounds<Pixels>),
}

pub(in crate::native_ui) struct MenuList {
    id: SharedString,
    label: SharedString,
    rows: Vec<MenuRow>,
    /// The groups that were opened or closed here.
    toggled: BTreeMap<SharedString, bool>,
    nav: ListNav,
    focus: FocusHandle,
    sub: Option<(usize, Entity<MenuList>)>,
    /// The list this one is a submenu of.
    parent: Option<gpui_kit::WeakEntity<MenuList>>,
    /// The list its topmost parent is, or itself.
    root: EntityId,
    /// Where it was drawn.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    hover: Option<Hover>,
    /// It draws its own card.
    framed: bool,
    /// Its rows are icons side by side.
    in_row: bool,
    min_width: f32,
    max_height: Option<f32>,
    room: Option<Room>,
    scroll: ScrollHandle,
    /// The row that is its view now.
    view: Option<SharedString>,
    /// What the pointer came to last: a view or the row of one, or another row.
    over: Option<Option<SharedString>>,
    /// Opens or leaves a view once the pointer rested.
    rest: Option<Task<()>>,
    /// How far the view has faded in.
    fade: Slide,
    glide: Glide,
    _leaves: Subscription,
}

/// The rows of `groups` in one list, with those of the groups that are open.
fn joined(groups: Vec<Vec<MenuRow>>, toggled: &BTreeMap<SharedString, bool>) -> Vec<MenuRow> {
    fn add(mut row: MenuRow, toggled: &BTreeMap<SharedString, bool>, rows: &mut Vec<MenuRow>) {
        let mut inside = Vec::new();
        if let Does::Group { open, rows } = &mut row.does {
            *open = toggled.get(&row.id).copied().unwrap_or(*open);
            if *open {
                inside = std::mem::take(rows);
            }
        }
        let depth = row.depth + 1;
        rows.push(row);
        for mut row in inside {
            row.depth = depth;
            add(row, toggled, rows);
        }
    }
    let mut rows = Vec::new();
    for group in groups {
        for (index, mut row) in group.into_iter().enumerate() {
            row.line = index == 0 && !rows.is_empty();
            add(row, toggled, &mut rows);
        }
    }
    rows
}

/// The reverse, with the rows of open groups back inside them.
fn split(rows: Vec<MenuRow>) -> Vec<Vec<MenuRow>> {
    fn put(row: MenuRow, depth: usize, into: &mut Vec<MenuRow>) {
        if depth > 0
            && let Some(MenuRow {
                does: Does::Group { rows, .. },
                ..
            }) = into.last_mut()
        {
            return put(row, depth - 1, rows);
        }
        into.push(row);
    }
    let mut groups = vec![Vec::new()];
    for mut row in rows {
        if row.line {
            groups.push(Vec::new());
        }
        let depth = std::mem::take(&mut row.depth);
        put(row, depth, groups.last_mut().expect("a group"));
    }
    groups
}

/// Whether the keyboard is in a text field.
pub(in crate::native_ui) fn in_field(window: &Window) -> bool {
    let contexts = window.context_stack();
    contexts
        .iter()
        .any(|context| context.contains(FIELD_CONTEXT))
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
            // A menu opened from it has the keyboard meanwhile.
            let covered = window.is_window_active()
                && open_in(window, cx).is_some_and(|open| open.list.entity_id() != list.root);
            if list.parent.is_none() && list.is_menu(window, cx) && !covered {
                close_later(cx.entity_id(), window, cx);
            }
        });
        let toggled = BTreeMap::new();
        Self {
            id,
            label,
            rows: joined(groups, &toggled),
            toggled,
            nav: ListNav::default(),
            focus,
            sub: None,
            parent: None,
            root: cx.entity_id(),
            bounds: Rc::default(),
            hover: None,
            framed: true,
            in_row: false,
            min_width: MIN_WIDTH,
            max_height: None,
            room: None,
            scroll: ScrollHandle::new(),
            view: None,
            over: None,
            rest: None,
            fade: Slide::opening(),
            glide: Glide::default(),
            _leaves: leaves,
        }
    }

    /// A list that is no menu of the window but part of a card or a view,
    /// which draws it. A pick leaves closing to its handler, and Escape, Tab
    /// and Left go on to what is around it.
    pub fn embedded(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        groups: Vec<Vec<MenuRow>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut list = Self::new(id.into(), label.into(), groups, window, cx);
        list.framed = false;
        list
    }

    /// Its rows scroll beyond this height.
    pub fn up_to(mut self, height: f32) -> Self {
        self.max_height = Some(height);
        self
    }

    /// Whether it belongs to the window's open menu.
    fn is_menu(&self, window: &Window, cx: &App) -> bool {
        let mut open = all_in(window, cx).iter();
        open.any(|open| open.list.entity_id() == self.root)
    }

    /// Shows these rows instead; the active row stays the active one.
    pub fn replace(&mut self, groups: Vec<Vec<MenuRow>>, window: &Window, cx: &mut Context<Self>) {
        let seen = |list: &Self| {
            let rows = list.rows.iter();
            rows.map(|row| {
                let on = match row.does {
                    Does::Switch(on, _) => Some(on),
                    _ => row.checked,
                };
                let label = (row.label.clone(), row.hint.clone());
                let says = (row.beside.clone(), row.state.clone(), row.busy.clone());
                (row.id.clone(), label, row.enabled, on, says)
            })
            .collect::<Vec<_>>()
        };
        let before = seen(self);
        let place = self.nav.active;
        let active = place.and_then(|index| Some(self.rows.get(index)?.id.clone()));
        let sub = self.sub.take();
        let sub = sub.map(|(index, sub)| (self.rows[index].id.clone(), sub));
        self.rows = joined(groups, &self.toggled);
        let place_of = |rows: &[MenuRow], id: &SharedString| {
            rows.iter().position(|row| row.enabled && row.id == *id)
        };
        self.nav.active = active.and_then(|id| place_of(&self.rows, &id));
        // A row of icons keeps its place instead, so that agents which appear
        // before the active one become active.
        if self.in_row {
            self.nav.active = place.and_then(|place| {
                let mut rows = self.rows.iter().enumerate();
                rows.find(|(index, row)| *index >= place && row.enabled)
                    .map(|(index, _)| index)
            });
        }
        let changed = seen(self) != before;
        // What was typed into the field found other rows.
        if changed && self.field().is_some() && self.nav.active.is_none() {
            self.nav.active = self
                .rows
                .iter()
                .position(|row| row.enabled && !matches!(row.does, Does::Group { open: true, .. }));
        }
        if let Some((id, sub)) = sub {
            let index = place_of(&self.rows, &id);
            if let Some(index) = index
                && let Does::Open(groups) = &mut self.rows[index].does
            {
                let groups = std::mem::take(groups);
                sub.update(cx, |sub, cx| sub.replace(groups, window, cx));
                self.sub = Some((index, sub));
            } else if sub.read(cx).has_focus(window, cx) {
                let (focus, window) = (self.focus.clone(), window.window_handle());
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| focus.focus(window, cx));
                });
            }
        }
        // This also runs while the window draws, which must not ask for
        // another frame each time.
        if changed {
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

    /// Whether someone types in it, or its view asked to stay: the pointer
    /// leaving does not close it.
    pub fn holds(&self, window: &Window, cx: &App) -> bool {
        self.pinned(cx) || in_field(window) && self.has_focus(window, cx)
    }

    fn field(&self) -> Option<&Entity<InputState>> {
        self.rows.iter().find_map(|row| match &row.does {
            Does::Field(input) => Some(input),
            _ => None,
        })
    }

    fn shown_view(&self) -> Option<(&SharedString, &View)> {
        let id = self.view.as_ref()?;
        self.rows.iter().find_map(|row| match &row.does {
            Does::View(view) if row.id == *id => Some((id, view)),
            _ => None,
        })
    }

    fn pinned(&self, cx: &App) -> bool {
        self.shown_view().is_some_and(|(_, view)| (view.pinned)(cx))
    }

    /// Which rows the keys reach: not the one that is its view now.
    fn reachable(&self) -> Vec<bool> {
        let view = self.shown_view().map(|(id, _)| id);
        let rows = self.rows.iter();
        rows.map(|row| row.enabled && Some(&row.id) != view)
            .collect()
    }

    /// Turns row `id` into its view, or the view back into the row.
    fn show_view(&mut self, id: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        self.rest = None;
        self.leave_sub(window, cx);
        self.view = id;
        self.fade = Slide::opening();
        let focus = match self.shown_view() {
            Some((_, view)) => (view.focus)(cx),
            None => self.focus.clone(),
        };
        focus.focus(window, cx);
        cx.notify();
    }

    /// The pointer came to a view or its row, or to another row.
    fn point_at(
        &mut self,
        over: Option<SharedString>,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Something is being dragged out.
        if event.pressed_button.is_some() || self.over.as_ref() == Some(&over) {
            return;
        }
        self.over = Some(over.clone());
        let wait = match (&over, &self.view) {
            (Some(over), view) if view.as_ref() != Some(over) => super::hover::OPEN,
            (None, Some(_)) => super::hover::CLOSE,
            _ => {
                self.rest = None;
                return;
            }
        };
        let timer = cx.background_executor().timer(wait);
        self.rest = Some(cx.spawn_in(window, async move |list, cx| {
            timer.await;
            let _ = list.update_in(cx, |list, window, cx| {
                if over.is_some() || !list.holds(window, cx) {
                    list.show_view(over, window, cx);
                }
            });
        }));
    }

    /// Scrolls the active row into view. A line before a group is a child of
    /// the list too.
    fn show_active(&self) {
        let Some(active) = self.nav.active.filter(|active| !self.rows[*active].stays) else {
            return;
        };
        let above = self.rows[..=active].iter().enumerate();
        let above = above.filter(|(index, _)| !self.leads(*index));
        let children: usize = above.map(|(_, row)| 1 + usize::from(row.line)).sum();
        self.scroll.scroll_to_item(children - 1);
    }

    /// Whether this row stays above the rows that scroll: the field of a list
    /// that starts with one.
    fn leads(&self, index: usize) -> bool {
        index == 0 && matches!(self.rows[index].does, Does::Field(_))
    }

    fn covers(&self, at: Point<Pixels>, cx: &App) -> bool {
        self.bounds.get().contains(&at)
            || self
                .sub
                .as_ref()
                .is_some_and(|(_, sub)| sub.read(cx).covers(at, cx))
    }

    /// Opens row `index`'s submenu, which gets the keyboard; when it was
    /// picked, its first row is active. Hovering takes the keyboard from no
    /// field.
    fn open_sub(
        &mut self,
        index: usize,
        picked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (parent, root) = (cx.weak_entity(), self.root);
        if !self.sub.as_ref().is_some_and(|(open, _)| *open == index) {
            self.leave_sub(window, cx);
            let Some(row) = self.rows.get_mut(index).filter(|row| row.enabled) else {
                return;
            };
            let Does::Open(groups) = &mut row.does else {
                return;
            };
            // The rows move into the submenu, and back when it closes.
            let groups = std::mem::take(groups);
            let (id, label) = (format!("{}-menu", row.id).into(), row.label.clone());
            let sub = cx.new(|cx| {
                let mut sub = Self::new(id, label, groups, window, cx);
                sub.parent = Some(parent);
                sub.root = root;
                sub
            });
            self.sub = Some((index, sub));
        }
        if let Some((_, sub)) = &self.sub
            && (picked || !in_field(window))
        {
            sub.update(cx, |sub, cx| {
                if picked {
                    sub.nav.active = sub.rows.iter().position(|row| row.enabled);
                }
                sub.focus.focus(window, cx);
                cx.notify();
            });
        }
        cx.notify();
    }

    /// Closes the open submenu and takes the keyboard back from it.
    fn leave_sub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, sub)) = self.sub.take() else {
            return;
        };
        if sub.read(cx).has_focus(window, cx) {
            self.focus.focus(window, cx);
        }
        let groups = sub.update(cx, |sub, cx| {
            sub.leave_sub(window, cx);
            split(std::mem::take(&mut sub.rows))
        });
        if let Some(row) = self.rows.get_mut(index) {
            row.does = Does::Open(groups);
        }
        cx.notify();
    }

    /// Opens or closes the group at `index`, which stays the active row.
    fn toggle(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(MenuRow {
            id,
            does: Does::Group { open, .. },
            ..
        }) = self.rows.get(index)
        else {
            return;
        };
        self.toggled.insert(id.clone(), !open);
        self.leave_sub(window, cx);
        self.rows = joined(split(std::mem::take(&mut self.rows)), &self.toggled);
        self.nav.active = Some(index);
        self.show_active();
        cx.notify();
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index).filter(|row| row.enabled) else {
            return;
        };
        match &row.does {
            Does::Pick(pick) => {
                let (pick, menu) = (Rc::clone(pick), self.is_menu(window, cx));
                // The menu is gone and the keyboard back before the row
                // acts, which may move the keyboard itself.
                window.defer(cx, move |window, cx| {
                    if menu {
                        close_menu(window, cx);
                    }
                    pick(&Picked, window, cx);
                });
            }
            Does::Switch(_, flip) => {
                let flip = Rc::clone(flip);
                self.nav.active = Some(index);
                window.defer(cx, move |window, cx| flip(&Picked, window, cx));
                cx.notify();
            }
            Does::Open(_) => self.open_sub(index, true, window, cx),
            Does::Group { .. } => self.toggle(index, window, cx),
            Does::View(_) => {
                self.nav.active = Some(index);
                self.show_view(Some(row.id.clone()), window, cx);
            }
            Does::Own(drawn) => {
                let at = At::ButtonStart(drawn.get());
                self.nav.active = Some(index);
                self.open_own(index, at, window, cx);
                cx.notify();
            }
            Does::Field(_) | Does::Note | Does::Control(_) => {}
        }
    }

    /// Shows the rows of group `id` from now on.
    pub fn open_group(&mut self, id: impl Into<SharedString>) {
        self.toggled.insert(id.into(), true);
    }

    /// Opens the menu of row `index`.
    fn open_own(&mut self, index: usize, at: At, window: &mut Window, cx: &mut App) {
        let row = &self.rows[index];
        let Some(rows) = row.menu.clone() else {
            return;
        };
        let (id, label) = own_menu(row);
        window.defer(cx, move |window, cx| {
            let groups = rows(window, cx);
            show_over(
                Menu {
                    id,
                    label,
                    groups,
                    at,
                },
                window,
                cx,
            );
        });
    }

    /// Opens the menu of row `index` at that row, for the menu key and an
    /// assistive tool.
    fn open_beside(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let at = At::ButtonStart(match &self.rows[index].does {
            Does::Own(drawn) => drawn.get(),
            _ => self.bounds.get(),
        });
        self.open_own(index, at, window, cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let menu = self.is_menu(window, cx);
        let key = event.keystroke.key.as_str();
        let typing = in_field(window);
        if key == "tab" && typing {
            cx.stop_propagation();
            self.next_control(event.keystroke.modifiers.shift, window, cx);
            return;
        }
        if matches!(key, "escape" | "tab") {
            if menu {
                cx.stop_propagation();
                close_later(self.root, window, cx);
            }
            return;
        }
        if !self.focus.is_focused(window) {
            let field = self.field().map(|field| field.focus_handle(cx));
            if field.is_some_and(|field| field.is_focused(window)) {
                self.key_in_field(event, window, cx);
            } else if key == "left" && !typing && self.view.is_some() && !self.pinned(cx) {
                // The view had no use for it.
                cx.stop_propagation();
                self.show_view(None, window, cx);
            }
            // Any other control in a row keeps its keys.
            return;
        }
        let menu_key = key == "menu" || key == "f10" && event.keystroke.modifiers.shift;
        if menu_key
            && let Some(index) = self.nav.active
            && self.rows.get(index).is_some_and(|row| row.menu.is_some())
        {
            cx.stop_propagation();
            self.open_beside(index, window, cx);
            return;
        }
        let mut keystroke = event.keystroke.clone();
        if self.in_row {
            keystroke.key = match keystroke.key.as_str() {
                "left" => "up".into(),
                "right" => "down".into(),
                "home" | "end" | "enter" => keystroke.key,
                _ => {
                    cx.stop_propagation();
                    return;
                }
            };
        }
        let handled = self.nav.key(&keystroke, &self.reachable());
        if handled != Some(ListKey::Back) || menu {
            cx.stop_propagation();
        }
        match handled {
            Some(ListKey::Moved) => {
                self.leave_sub(window, cx);
                self.show_active();
                cx.notify();
            }
            Some(ListKey::Pick(index)) => self.pick(index, window, cx),
            Some(ListKey::Into(index)) => match self.rows[index].does {
                Does::Open(_) | Does::View(_) | Does::Group { open: false, .. } => {
                    self.pick(index, window, cx);
                }
                _ => {}
            },
            Some(ListKey::Back) => {
                let active = self.nav.active.map(|index| (index, &self.rows[index].does));
                if let Some((index, Does::Group { open: true, .. })) = active {
                    cx.stop_propagation();
                    self.toggle(index, window, cx);
                } else if let Some(parent) = self.parent.clone() {
                    cx.stop_propagation();
                    window.defer(cx, move |window, cx| {
                        let _ = parent.update(cx, |parent, cx| parent.leave_sub(window, cx));
                    });
                }
            }
            None => self.type_into_field(&event.keystroke, window, cx),
        }
    }

    /// Up and Down in the field move through the rows, which get the keyboard
    /// back; Enter picks the active one.
    fn key_in_field(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(event.keystroke.key.as_str(), "up" | "down" | "enter") {
            return;
        }
        match self.nav.key(&event.keystroke, &self.reachable()) {
            Some(ListKey::Moved) => {
                self.focus.focus(window, cx);
                self.show_active();
                cx.notify();
            }
            Some(ListKey::Pick(index)) => self.pick(index, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// A key of the list that is text, or that edits it, goes to the field.
    fn type_into_field(
        &self,
        keystroke: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.field().cloned() else {
            return;
        };
        let held = &keystroke.modifiers;
        let key = keystroke.key.as_str();
        let pastes = key == "v" && held.secondary(cx) && !held.alt && !held.shift;
        let typed = keystroke
            .key_char
            .clone()
            .filter(|text| !text.chars().any(char::is_control));
        let plain = !held.control && !held.platform && !held.alt;
        if !pastes && (!plain || typed.is_none() && key != "backspace") {
            return;
        }
        field.update(cx, |field, cx| field.focus(window, cx));
        if pastes {
            window.dispatch_action(Box::new(Paste), cx);
        } else if key == "backspace" {
            window.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        } else if let Some(typed) = typed {
            field.update(cx, |field, cx| field.replace(typed, window, cx));
        }
    }

    /// Tab in a field goes round the controls of this list.
    fn next_control(&self, back: bool, window: &mut Window, cx: &mut App) {
        let mut seen = Vec::new();
        loop {
            if back {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            let focused = window.focused(cx);
            if self.focus.contains_focused(window, cx) {
                return;
            }
            if seen.contains(&focused) {
                self.focus.focus(window, cx);
                return;
            }
            seen.push(focused);
        }
    }

    /// One child of the list, without the line above it.
    fn draw_row(
        &self,
        index: usize,
        digit: Option<Option<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let row = &self.rows[index];
        match &row.does {
            Does::Note => {
                return div()
                    .id(row.id.clone())
                    .role(Role::Label)
                    .aria_label(row.label.clone())
                    .flex_none()
                    .px_2()
                    .pt(ui_px(6.0))
                    .pb(ui_px(2.0))
                    .text_size(ui_px(11.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(match row.state {
                        Some((_, true)) => theme.git_deleted,
                        _ => theme.text_muted,
                    })
                    .child(row.label.clone())
                    .into_any_element();
            }
            Does::Control(draw) => {
                let draw = Rc::clone(draw);
                return div()
                    .id(row.id.clone())
                    .flex_none()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.text_primary)
                    .child(draw(window, cx))
                    .into_any_element();
            }
            Does::Field(input) => {
                let mark = match &row.busy {
                    Some(work) => Some(spinner(work, cx)),
                    None => row.icon.as_ref().map(RowIcon::draw),
                };
                let controls = row.controls.clone();
                let controls = controls.map(|draw| draw(window, cx));
                return div()
                    .flex_none()
                    .p_1()
                    .child(
                        Input::new(input)
                            .small()
                            .id(row.id.clone())
                            .aria_label(row.label.clone())
                            .when_some(mark, |input, mark| input.prefix(mark))
                            .when_some(controls, |input, controls| input.suffix(controls)),
                    )
                    .into_any_element();
            }
            _ => {}
        }
        let sub = self.sub.as_ref().filter(|(open, _)| *open == index);
        let sub = sub.map(|(_, sub)| sub.clone());
        let expanded = match row.does {
            Does::Open(_) => Some(sub.is_some()),
            Does::View(_) => Some(false),
            Does::Group { open, .. } => Some(open),
            _ => None,
        };
        let group = match row.does {
            Does::Group { open, .. } => Some(open),
            _ => None,
        };
        let switched = match row.does {
            Does::Switch(on, _) => Some(on),
            _ => None,
        };
        let enabled = row.enabled;
        let keys = row.keys.as_ref().and_then(|keys| keys.label(cx));
        let hovered: SharedString = format!("{}-{}", self.id, row.id).into();
        let opens = matches!(row.does, Does::Open(_) | Does::View(_));
        let view = matches!(row.does, Does::View(_)).then(|| row.id.clone());
        let menu = row.menu.is_some();
        // A button, so that a row that is off says so; the keyboard stays
        // with the list.
        let cell = Button::new(row.id.clone())
            .focusable(false)
            .disabled(!enabled)
            .role(match row.checked.or(switched) {
                Some(_) => Role::MenuItemCheckBox,
                None => Role::MenuItem,
            })
            .accessibility_label(row.name.clone().unwrap_or_else(|| row.label.clone()))
            .when_some(expanded, |row, open| row.aria_expanded(open))
            .when_some(row.checked.or(switched), |row, on| {
                row.aria_toggled(Toggled::from(on))
            })
            .when_some(digit.flatten(), |row, digit| {
                row.aria_keyshortcuts(digit.to_string())
            })
            .group(hovered.clone())
            .relative()
            .flex_none()
            .h(ui_px(ROW_HEIGHT))
            .px_2()
            .justify_start()
            .line_height(relative(1.5))
            .gap_2()
            .rounded_md()
            .text_size(ui_px(ROW_TEXT))
            .text_color(theme.text_primary)
            .when(!enabled, |row| row.opacity(0.4))
            .when(self.nav.active == Some(index), |row| {
                // The cells of a row of icons light up more.
                let fill = if self.in_row {
                    theme.hover_strong
                } else {
                    theme.hover
                };
                row.bg(fill).aria_active_descendant()
            })
            .when(row.drag.is_some(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .mx(ui_px(-4.0))
                        .text_color(theme.text_muted)
                        .opacity(0.5)
                        .group_hover(hovered.clone(), |grip| grip.opacity(1.0))
                        .child(icon(Glyph::GripVertical).size(ui_px(SMALL_ICON))),
                )
            })
            .children(group.map(|open| {
                icon(Glyph::ChevronRight)
                    .size(ui_px(SMALL_ICON))
                    .text_color(theme.text_muted)
                    .when(open, |chevron| {
                        chevron.rotate(radians(std::f32::consts::FRAC_PI_2))
                    })
            }))
            .children(row.icon.as_ref().map(|picture| {
                match picture {
                    RowIcon::Glyph(glyph) if row.quiet => icon(*glyph)
                        .size(ui_px(ROW_MARK + 1.0))
                        .text_color(theme.text_muted)
                        .into_any_element(),
                    picture => picture.draw(),
                }
            }))
            .map(|cell| {
                if let Some(beside) = &row.beside {
                    // It gives way before the label does.
                    let mut beside = div().flex_1().truncate().child(beside.clone());
                    beside.style().flex_shrink = Some(100.0);
                    return cell
                        .child(div().min_w_0().truncate().child(row.label.clone()))
                        .child(beside.text_color(theme.text_muted));
                }
                if !self.in_row || row.icon.is_none() {
                    return cell.child(div().flex_1().truncate().child(row.label.clone()));
                }
                let name = row.name.clone().unwrap_or_else(|| row.label.clone());
                cell.w(ui_px(ROW_HEIGHT))
                    .justify_center()
                    .tip(Tip::new(name).top())
            })
            .when(row.checked == Some(true), |row| {
                row.child(
                    icon(Glyph::Check)
                        .size(ui_px(ROW_MARK))
                        .text_color(theme.text_secondary),
                )
            })
            .children(
                [row.hint.clone(), keys.map(SharedString::from)]
                    .into_iter()
                    .flatten()
                    .map(|text| div().flex_none().text_color(theme.text_muted).child(text)),
            )
            .children(row.state.clone().map(|(text, wrong)| {
                let color = if wrong {
                    theme.git_deleted
                } else {
                    theme.text_muted
                };
                div()
                    .id("row-state")
                    .role(Role::Label)
                    .aria_label(text.clone())
                    .flex_none()
                    .text_color(color)
                    .child(text)
            }))
            .children(row.busy.as_ref().map(|work| spinner(work, cx)))
            .when_some(row.tip.clone(), |cell, tip| cell.tip(tip))
            .when(opens, |row| {
                row.child(
                    icon(Glyph::ChevronRight)
                        .size(ui_px(ROW_MARK))
                        .text_color(theme.text_muted),
                )
            })
            .children(switched.map(|on| switch_track(on, &theme)))
            .children(digit.map(|digit| {
                match digit {
                    Some(digit) => kbd(digit.to_string(), cx)
                        .bg(theme.text_primary.opacity(0.07))
                        .text_color(theme.text_muted),
                    // Every row keeps the room, so its keys stay in place.
                    None => div().flex_none().w(ui_px(DIGIT)),
                }
            }))
            .when(enabled, |cell| {
                cell.map(|cell| match row.drag {
                    Some(_) => cell.cursor_grab(),
                    None => cell.cursor_pointer(),
                })
                .on_mouse_move(cx.listener(move |list, event, window, cx| {
                    list.point_at(view.clone(), event, window, cx);
                    let typing = in_field(window);
                    let in_sub = list.sub.as_ref();
                    // Whoever types in a submenu keeps it.
                    if list.nav.active == Some(index)
                        || typing
                            && in_sub.is_some_and(|(_, sub)| sub.read(cx).has_focus(window, cx))
                    {
                        return;
                    }
                    list.nav.active = Some(index);
                    list.leave_sub(window, cx);
                    list.open_sub(index, false, window, cx);
                    cx.notify();
                }))
                .on_click(cx.listener(move |list, _, window, cx| {
                    cx.stop_propagation();
                    if !matches!(
                        list.rows.get(index).map(|row| &row.does),
                        Some(Does::Own(_))
                    ) {
                        list.pick(index, window, cx);
                    }
                }))
            })
            .when_some(row.drag.clone().filter(|_| enabled), |row, press| {
                row.on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    press(event, window, cx);
                })
            })
            .when(menu, |row| {
                let list = cx.weak_entity();
                let row = row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |list, event: &MouseDownEvent, window, cx| {
                        list.open_own(index, At::Pointer(event.position), window, cx);
                    }),
                );
                StatefulButton(row)
                    .on_a11y_action(AccessibleAction::ShowContextMenu, move |_, window, cx| {
                        let _ = list.update(cx, |list, cx| list.open_beside(index, window, cx));
                    })
                    .0
            })
            .children(sub.map(|sub| self.draw_sub(sub, window)));
        let own = match &row.does {
            Does::Own(drawn) => Some(Rc::clone(drawn)),
            _ => None,
        };
        let shows_more = (group.is_some() || own.is_some()) && row.busy.is_none() && !row.bare;
        let more = row.menu.clone().filter(|_| shows_more);
        let controls = row.controls.clone();
        if more.is_none() && controls.is_none() && own.is_none() {
            return cell.into_any_element();
        }
        // Beside the row, not in it, so that it keeps its own press.
        let (id, label) = own_menu(row);
        let controls = controls.map(|draw| draw(window, cx));
        let button = more.map(|more| {
            let button = icon_button(
                SharedString::from(format!("{id}-button")),
                Glyph::Ellipsis,
                label.clone(),
            );
            let button = MenuButton::new(button.xsmall(), id, label, move |window, cx| {
                more(window, cx)
            });
            button.over()
        });
        let around: SharedString = format!("{hovered}-more").into();
        div()
            .group(around.clone())
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .child(cell)
            .children(own.map(|drawn| {
                canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0()
            }))
            .child(
                div()
                    .absolute()
                    .right(ui_px(DIGIT + 12.0))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .opacity(0.0)
                    .group_hover(around, |more| more.opacity(1.0))
                    // What the row says at its end is under them.
                    .rounded_md()
                    .bg(theme.surface[1])
                    .children(controls)
                    .children(button),
            )
            .into_any_element()
    }

    fn draw_sub(&self, sub: Entity<Self>, window: &Window) -> AnyElement {
        // A submenu opens to the left when the right has no room.
        let flips =
            self.bounds.get().right() + px(MAX_WIDTH + MARGIN) > window.viewport_size().width;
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
        .into_any_element()
    }

    /// The view over the rows that are left.
    fn draw_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (id, view) = self.shown_view()?;
        let (id, draw) = (id.clone(), view.draw.clone());
        let (shown, moves) = self.fade.out(cx);
        if moves {
            window.request_animation_frame();
        }
        Some(
            div()
                .flex_none()
                .opacity(shown)
                .on_mouse_move(cx.listener(move |list, event, window, cx| {
                    list.point_at(Some(id.clone()), event, window, cx);
                }))
                .child(draw)
                .into_any_element(),
        )
    }
}

fn spinner(work: &SharedString, cx: &App) -> AnyElement {
    div()
        .id(work.clone())
        .role(Role::Status)
        .aria_label(work.clone())
        .flex_none()
        .text_color(cx.cate().app.text_muted)
        .child(Spinner::new().xsmall())
        .into_any_element()
}

/// The id and the name of a row's own menu.
fn own_menu(row: &MenuRow) -> (SharedString, SharedString) {
    (
        format!("{}-actions", row.id).into(),
        format!("{} actions", row.label).into(),
    )
}

/// The switch at the end of a row (Electron `SwitchTrack`, small).
fn switch_track(on: bool, theme: &super::theme::Palette) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .relative()
        .w(ui_px(28.0))
        .h(ui_px(16.0))
        .rounded_full()
        .bg(if on { theme.accent } else { theme.surface[6] })
        .child(
            div()
                .absolute()
                .top(ui_px(2.0))
                .left(ui_px(if on { 14.0 } else { 2.0 }))
                .size(ui_px(12.0))
                .rounded_full()
                .bg(gpui_kit::white()),
        )
}

impl Focusable for MenuList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MenuList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.cate().app.clone();
        let bounds = self.bounds.clone();
        let reachable = self.reachable();
        // Digits show while they work: with the keyboard in the list.
        let numbered = !self.in_row && reachable.iter().filter(|on| **on).count() > 1;
        let counts = self.focus.is_focused(window);
        let view = self.draw_view(window, cx);
        let alone = self.pinned(cx);
        let line = || {
            div()
                .flex_none()
                .h(px(1.0))
                .mx_2()
                .my_1()
                .bg(theme.text_primary.opacity(0.07))
                .into_any_element()
        };
        let (mut lead, mut rows, mut tail) = (None, Vec::new(), Vec::new());
        for index in 0..self.rows.len() {
            let row = &self.rows[index];
            if alone || self.view.as_ref() == Some(&row.id) && view.is_some() {
                continue;
            }
            let (stays, starts) = (row.stays, row.line && !self.in_row);
            let digit = numbered.then(|| digit_of(index, &reachable).filter(|_| counts));
            let drawn = self.draw_row(index, digit, window, cx);
            let drawn = if self.in_row {
                rise_in(index, drawn)
            } else {
                drawn
            };
            if self.leads(index) {
                lead = Some(drawn);
                continue;
            }
            let part = if stays { &mut tail } else { &mut rows };
            if starts {
                part.push(line());
            }
            part.push(drawn);
        }
        // A popup whose rows turn into views glides from one height to the
        // next, its last row in place.
        let morphs = self
            .rows
            .iter()
            .any(|row| matches!(row.does, Does::View(_)));
        let height = self.glide.height(cx).filter(|_| morphs);
        if height.is_some_and(|(_, moves)| moves) {
            window.request_animation_frame();
        }
        if !rows.is_empty() && view.is_some() {
            rows.insert(0, line());
        }
        rows.splice(0..0, view);
        let (glide, scroll, last) = (self.glide.clone(), self.scroll.clone(), rows.len());
        let rows = div()
            .id("rows")
            .w_full()
            .min_h_0()
            .when(!self.framed && self.room.is_none(), Styled::flex_grow_1)
            .flex()
            .when(!self.in_row, |list| list.flex_col())
            .when(self.in_row, |list| list.justify_center())
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .when_some(height, |list, (height, moves)| {
                list.h(height).when(moves, |list| list.justify_end())
            })
            .children(rows);
        let measure = morphs.then(|| {
            canvas(
                move |_, window, cx| {
                    let first = scroll.bounds_for_item(0);
                    let last = scroll.bounds_for_item(last.saturating_sub(1));
                    if let (Some(first), Some(last)) = (first, last)
                        && glide.settle(last.bottom() - first.top(), cx)
                    {
                        window.request_animation_frame();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_0()
        });
        let hovered = cx.entity();
        let room = window.viewport_size();
        let most = match self.room {
            Some(Room::OverBar) => popup_height(None, window),
            Some(Room::Beside(button)) => popup_height(Some(button), window),
            None => room.height - px(2.0 * MARGIN),
        };
        div()
            .id(self.id.clone())
            .role(Role::Menu)
            .aria_label(self.label.clone())
            .track_focus(&self.focus)
            .key_context(KEYBOARD_CONTEXT)
            .on_key_down(cx.listener(Self::key))
            .min_h_0()
            // Its last rows stay at the end of a card that is higher.
            .when(!self.framed && self.room.is_none(), Styled::flex_grow_1)
            .when(self.framed || self.room.is_some(), |list| list.max_h(most))
            .when_some(self.max_height, |list, height| list.max_h(ui_px(height)))
            // Part of a card, it leaves the pointer to what is around it too.
            .when(self.framed || self.room.is_some() || self.in_row, |list| {
                list.occlude()
            })
            .flex()
            .flex_col()
            .p_1()
            .map(|list| {
                if !self.framed {
                    return list.w_full();
                }
                list.min_w(ui_px(self.min_width))
                    .max_w(ui_px(MAX_WIDTH))
                    .rounded(ui_px(8.0))
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(super::controls::dialog_border())
                    .bg(theme.surface[1])
                    // Legacy `POPOVER_SURFACE`.
                    .shadow(vec![BoxShadow {
                        color: gpui_kit::hsla(0.0, 0.0, 0.0, 0.8),
                        offset: point(px(0.0), px(12.0)),
                        blur_radius: px(32.0),
                        spread_radius: px(-12.0),
                        inset: false,
                    }])
            })
            .capture_any_mouse_down(cx.listener(|list, _, window, cx| {
                // A press on a heading, a gap or a button leaves the keys with
                // the list, or with the view it shows; a field takes them. An
                // open submenu sees to its own.
                if list
                    .sub
                    .as_ref()
                    .is_some_and(|(_, sub)| sub.read(cx).has_focus(window, cx))
                {
                    return;
                }
                let whole = list.focus.clone();
                let keys = match list.shown_view() {
                    Some((_, view)) => (view.focus)(cx),
                    None => whole.clone(),
                };
                window.defer(cx, move |window, cx| {
                    if whole.contains_focused(window, cx)
                        && !keys.is_focused(window)
                        && !in_field(window)
                    {
                        keys.focus(window, cx);
                    }
                });
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_hover(move |over, window, cx| {
                let hover = hovered.update(cx, |list, _| {
                    if !over {
                        list.over = None;
                        list.rest = None;
                    }
                    list.hover.clone()
                });
                // It asks the open menu, which is this list.
                if let Some(hover) = hover {
                    hover(*over, window, cx);
                }
            })
            .when(self.framed || self.room.is_some(), |list| {
                list.when(self.parent.is_none(), |list| {
                    list.on_mouse_down_out(cx.listener(|_, event: &MouseDownEvent, window, cx| {
                        // Its own button closes it with the click.
                        let on_button = open_in(window, cx)
                            .and_then(|open| open.at.button())
                            .is_some_and(|button| button.contains(&event.position));
                        // A press on a question one of its rows asked is
                        // no press elsewhere.
                        if on_button || window.has_active_prompt() {
                            return;
                        }
                        // Asked once this list is free: it is one of the menus.
                        let (list, at) = (cx.entity_id(), event.position);
                        window.defer(cx, move |window, cx| {
                            if !menu_covers(at, window, cx) {
                                close_later(list, window, cx);
                            }
                        });
                    }))
                })
            })
            .child(
                canvas(move |drawn, _, _| bounds.set(drawn), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(lead)
            .child(rows)
            .children(tail)
            .children(measure)
    }
}

#[cfg(test)]
mod tests {
    use super::{BTreeMap, Does, MenuRow, joined, split};
    use std::{fs, path::Path};

    fn ids(rows: &[MenuRow]) -> Vec<(&str, usize, bool)> {
        rows.iter()
            .map(|row| (row.id.as_ref(), row.depth, row.line))
            .collect()
    }

    #[test]
    fn an_open_group_shows_its_rows_and_takes_them_back() {
        let row = |id: &'static str| MenuRow::new(id, id, |_, _, _| {});
        let groups = vec![
            vec![row("first")],
            vec![
                MenuRow::group(
                    "outer",
                    "outer",
                    true,
                    vec![
                        MenuRow::group("inner", "inner", false, vec![row("deep")]),
                        row("beside"),
                    ],
                ),
                row("last"),
            ],
        ];
        let mut toggled = BTreeMap::new();
        let rows = joined(groups, &toggled);
        let start = [
            ("first", 0, false),
            ("outer", 0, true),
            ("inner", 1, false),
            ("beside", 1, false),
            ("last", 0, false),
        ];
        assert_eq!(ids(&rows), start);

        toggled.insert("inner".into(), true);
        let rows = joined(split(rows), &toggled);
        assert_eq!(ids(&rows)[3], ("deep", 2, false));
        assert_eq!(rows.len(), 6);

        toggled.insert("outer".into(), false);
        let rows = joined(split(rows), &toggled);
        assert_eq!(
            ids(&rows),
            [("first", 0, false), ("outer", 0, true), ("last", 0, false)]
        );
        let Does::Group { rows: inside, .. } = &rows[1].does else {
            panic!("the group is one still");
        };
        assert_eq!(inside.len(), 2);

        // Opened again, the inner one is as it was left.
        toggled.insert("outer".into(), true);
        assert_eq!(joined(split(rows), &toggled).len(), 6);
    }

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
