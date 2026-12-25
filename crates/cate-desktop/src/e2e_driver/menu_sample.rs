//! Menus made of parts that no menu of the app uses yet, for the driver to
//! use. What they do is told by the last row of the menu `parts`.

use super::design::{self, At, Glyph, Menu, MenuList, MenuRow, MenuView, RowIcon, ui_px};
use gpui_kit::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, Global, SharedString, Window,
    component::{
        input::{Input, InputEvent, InputState},
        slider::SliderState,
    },
    div, point,
    prelude::*,
    px,
};

const PARTS: &str = "sample-parts";
const FIND: &str = "sample-find";

/// What the menus stand for.
struct Sample {
    told: SharedString,
    on: bool,
    size: Entity<InputState>,
    query: Entity<InputState>,
    skills: Entity<Skills>,
    share: Entity<SliderState>,
}

struct Shown(Entity<Sample>);
impl Global for Shown {}

/// A view with a list of its own, a field and a button that pins it.
struct Skills {
    list: Entity<MenuList>,
    name: Entity<InputState>,
    pinned: bool,
}

impl MenuView for Skills {
    fn pinned(&self) -> bool {
        self.pinned
    }
}

impl Focusable for Skills {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.list.focus_handle(cx)
    }
}

impl Render for Skills {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .h(ui_px(180.0))
            .child(
                Input::new(&self.name)
                    .id("skill-name")
                    .aria_label("Skill name"),
            )
            .child(
                design::button("pin", "Pin").on_click(cx.listener(|view, _, _, cx| {
                    view.pinned = !view.pinned;
                    cx.notify();
                })),
            )
            .child(self.list.clone())
    }
}

fn tell(what: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let sample = cx.global::<Shown>().0.clone();
    sample.update(cx, |sample, _| sample.told = what.into());
    let rows = parts(cx);
    design::update_menu(PARTS, rows, window, cx);
}

fn tells(id: &'static str) -> MenuRow {
    MenuRow::new(id, id, move |_, window, cx| tell(id, window, cx))
}

fn sample(window: &mut Window, cx: &mut App) -> Entity<Sample> {
    if let Some(shown) = cx.try_global::<Shown>() {
        return shown.0.clone();
    }
    let list = cx.new(|cx| {
        let rows = vec![tells("Review"), tells("Commit")];
        MenuList::embedded("sample-skills", "Skill list", vec![rows], window, cx)
    });
    let skills = cx.new(|cx| Skills {
        list,
        name: cx.new(|cx| InputState::new(window, cx)),
        pinned: false,
    });
    let sample = cx.new(|cx| {
        let size = cx.new(|cx| InputState::new(window, cx).default_value("10"));
        cx.subscribe_in(&size, window, |_, size, event, window, cx| {
            if matches!(event, InputEvent::Blur) {
                let size = format!("size {}", size.read(cx).value());
                cx.defer_in(window, |_, window, cx| {
                    window.defer(cx, move |window, cx| tell(size, window, cx));
                });
            }
        })
        .detach();
        let query = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe_in(&query, window, |_, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                window.defer(cx, |window, cx| {
                    let rows = find(cx);
                    design::update_menu(FIND, rows, window, cx);
                });
            }
        })
        .detach();
        Sample {
            told: "nothing".into(),
            on: false,
            size,
            query,
            skills,
            share: cx.new(|_| SliderState::new().min(0.0).max(4.0).step(1.0)),
        }
    });
    cx.set_global(Shown(sample.clone()));
    sample
}

fn parts(cx: &App) -> Vec<Vec<MenuRow>> {
    let sample = cx.global::<Shown>().0.read(cx);
    let (size, share, on) = (sample.size.clone(), sample.share.clone(), sample.on);
    let field = MenuRow::control("size", move |_, _| {
        div()
            .child(Input::new(&size).id("size-field").aria_label("Size"))
            .child(design::button("half", "Half").on_click(|_, _, _| {}))
            .into_any_element()
    });
    let amount = MenuRow::control("amount", move |_, cx| {
        let shown = match share.read(cx).value().end() {
            0.0 => "None".to_owned(),
            1.0 => "Best spot".to_owned(),
            value => value.to_string(),
        };
        design::slider(&share, "Spots", shown, cx).into_any_element()
    });
    let actions = |_: &mut Window, _: &mut App| vec![vec![tells("Refresh"), tells("Remove")]];
    let dragged = tells("alpha")
        .icon(RowIcon::Glyph(Glyph::FileText))
        .drag(|_, window, cx| tell("pressed alpha", window, cx));
    vec![
        vec![
            MenuRow::view("Skills", "Skills", &sample.skills),
            MenuRow::switch("Screen", "Screen", on, |_, window, cx| {
                let sample = cx.global::<Shown>().0.clone();
                sample.update(cx, |sample, _| sample.on = !sample.on);
                tell("flipped", window, cx);
            }),
            MenuRow::submenu(
                "Viewport",
                "Viewport",
                vec![vec![tells("Small"), tells("Large")], vec![field]],
            ),
            MenuRow::group(
                "Repository",
                "Repository",
                false,
                vec![dragged.menu(actions), tells("beta")],
            )
            .menu(actions),
        ],
        vec![amount],
        vec![
            tells("Note"),
            MenuRow::note(format!("Last: {}", sample.told)),
        ],
    ]
}

fn find(cx: &App) -> Vec<Vec<MenuRow>> {
    let query = &cx.global::<Shown>().0.read(cx).query;
    let typed = query.read(cx).value();
    let names = (1..=40).map(|number| format!("branch {number}"));
    let rows = names
        .filter(|name| name.contains(typed.as_ref()))
        .map(|name| {
            let told = name.clone();
            MenuRow::new(name.clone(), name, move |_, window, cx| {
                tell(told.clone(), window, cx);
            })
        });
    vec![
        [MenuRow::field("Find a branch", query)]
            .into_iter()
            .chain(rows)
            .collect(),
        vec![tells("Back").stays()],
    ]
}

pub(crate) fn open(name: &str, (x, y): (f64, f64), window: &mut Window, cx: &mut App) {
    sample(window, cx);
    let (id, groups) = match name {
        "find" => (FIND, find(cx)),
        _ => (PARTS, parts(cx)),
    };
    let menu = Menu {
        id: id.into(),
        label: id.into(),
        groups,
        at: At::Pointer(point(px(x as f32), px(y as f32))),
    };
    design::show_menu(menu, window, cx);
}
