//! What a page asks the person for: its dialogs drawn over it (Electron
//! `PageDialog`), its dropdowns, colors and dates as a menu, and the Mac's
//! panel for its files. Only the page waits.

use super::{BrowserVisual, WorkspaceCanvas};
use crate::native_ui::{
    design::{self, ActiveCateTheme, At, Menu, MenuRow, close_menu, metrics, show_menu, ui_px},
    design::{list_nav::ListKey, list_nav::ListNav, menu_shows},
    message_dialog,
    worker::{BrowserCanvasDemand, PagePicked, Request},
};
use cate_model::PanelId;
use cate_protocol::browser_host::{
    MAX_PAGE_FILES, MAX_PAGE_FILES_BYTES, PageArea, PageAsk, PageChoice, PageReply, PageRequest,
};
use gpui_kit::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    PathPromptOptions, Pixels, Point, PromptButton, PromptLevel, Role, SharedString, WeakEntity,
    Window, canvas,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
    px, relative, rgb, size,
};
use jiff::{ToSpan, civil::Date};
use std::{path::PathBuf, rc::Rc, time::Duration, time::Instant};

const WIDTH: f32 = 384.0;
const PICKER: &str = "browser-page-picker";
/// How long after a click or key a page may open a menu or the file panel, as
/// in Chromium.
const ACTIVATION: Duration = Duration::from_secs(5);
/// A message up to this length is the dialog's title.
const SHORT: usize = 80;

/// The request a page waits with, as this window shows it.
pub(super) struct Asked {
    id: u64,
    tab: u64,
    shows: Shows,
}

enum Shows {
    Dialog(Entity<PageDialog>),
    Menu,
    Files,
    /// Left to an agent, or to the page.
    Nothing,
}

impl BrowserVisual {
    /// The person did something in this page.
    pub(super) fn act(&mut self) {
        self.acted = Some(Instant::now());
        // The person took the page back.
        self.agent = None;
    }
}

/// Which answer the person gave, and to what.
#[derive(Clone)]
struct Asker {
    canvas: WeakEntity<WorkspaceCanvas>,
    panel: PanelId,
    id: u64,
}

impl Asker {
    fn answer(&self, reply: PageReply, window: &mut Window, cx: &mut App) {
        let _ = self.canvas.update(cx, |canvas, cx| {
            canvas.answer_page(&self.panel, self.id, PagePicked::Reply(reply), window, cx);
        });
    }
}

impl WorkspaceCanvas {
    pub(super) fn page_asks(
        &mut self,
        demand: &BrowserCanvasDemand,
        request: Option<PageRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(surface) = self.browser_surface.0.get(&demand.panel) else {
            return;
        };
        let visual = Rc::clone(&surface.visual);
        let focus = surface.focus.clone();
        let Some(PageRequest { id, ask }) = request else {
            let gone = visual.borrow_mut().asked.take();
            self.page_asked_no_more(gone, &focus, window, cx);
            return;
        };
        {
            let visual = visual.borrow();
            let shown = visual.asked.as_ref();
            if shown.is_some_and(|asked| asked.id == id && asked.tab == demand.tab)
                || visual.answered == Some(id)
            {
                return;
            }
        }
        let before = visual.borrow_mut().asked.take();
        self.page_asked_no_more(before, &focus, window, cx);
        let asker = Asker {
            canvas: cx.weak_entity(),
            panel: demand.panel.clone(),
            id,
        };
        let has_keyboard = window.is_window_active() && focus.is_focused(window);
        let site = self.page_site(demand);
        let shows = match ask {
            PageAsk::Alert { message } => Some((message, None, false)),
            PageAsk::Confirm { message } => Some((message, None, true)),
            PageAsk::Prompt { message, text } => Some((message, Some(text), true)),
            ask => {
                // A page opens these only right after the person used it. An
                // agent answers its own file chooser.
                let acted = visual
                    .borrow_mut()
                    .acted
                    .take()
                    .is_some_and(|acted| acted.elapsed() < ACTIVATION);
                let shows = if !acted || !has_keyboard {
                    Shows::Nothing
                } else if let PageAsk::Files { multiple } = ask {
                    self.choose_page_files(asker.clone(), multiple, window, cx);
                    Shows::Files
                } else {
                    let drawn = visual.borrow().drawn.borrow().clone();
                    let shown = drawn.is_some_and(|(page, transform)| {
                        let place = |at: PageArea| {
                            let side = |value: i32, extent: Pixels, all: u16| {
                                px(value as f32 * extent.as_f32() / f32::from(all))
                            };
                            let (drawn, all) = (page.bounds.size, page.viewport);
                            transform.area_to_window(Bounds::new(
                                page.bounds.origin
                                    + Point::new(
                                        side(at.x, drawn.width, all.width),
                                        side(at.y, drawn.height, all.height),
                                    ),
                                size(
                                    side(at.width, drawn.width, all.width),
                                    side(at.height, drawn.height, all.height),
                                ),
                            ))
                        };
                        show_picker(&asker, ask, place, window, cx);
                        menu_shows(PICKER, window, cx)
                    });
                    if shown { Shows::Menu } else { Shows::Nothing }
                };
                visual.borrow_mut().asked = Some(Asked {
                    id,
                    tab: demand.tab,
                    shows,
                });
                cx.notify();
                return;
            }
        };
        let Some((message, text, cancels)) = shows else {
            return;
        };
        let dialog = cx.new(|cx| PageDialog::new(asker, site, message, text, cancels, window, cx));
        if has_keyboard {
            dialog.read(cx).focus_handle(cx).focus(window, cx);
        }
        visual.borrow_mut().asked = Some(Asked {
            id,
            tab: demand.tab,
            shows: Shows::Dialog(dialog),
        });
        cx.notify();
    }

    fn page_site(&self, demand: &BrowserCanvasDemand) -> SharedString {
        self.browser_state(&demand.panel)
            .and_then(|state| {
                let tab = state.tabs.into_iter().find(|tab| tab.id == demand.tab)?;
                let origin = url::Url::parse(&tab.url).ok()?.origin();
                origin.is_tuple().then(|| origin.ascii_serialization())
            })
            .map_or_else(|| "This page".into(), Into::into)
    }

    /// Takes away what the page no longer waits for.
    fn page_asked_no_more(
        &self,
        asked: Option<Asked>,
        page: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match asked.map(|asked| asked.shows) {
            Some(Shows::Dialog(dialog)) => {
                if dialog.read(cx).focus.contains_focused(window, cx) {
                    page.focus(window, cx);
                }
                cx.notify();
            }
            Some(Shows::Menu) if menu_shows(PICKER, window, cx) => {
                close_menu(window, cx);
            }
            _ => {}
        }
    }

    fn answer_page(
        &mut self,
        panel: &PanelId,
        id: u64,
        picked: PagePicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(surface) = self.browser_surface.0.get(panel) else {
            return;
        };
        let focus = surface.focus.clone();
        let visual = Rc::clone(&surface.visual);
        let (demand, asked) = {
            let visual = visual.borrow();
            let asked = visual.asked.as_ref().filter(|asked| asked.id == id);
            (visual.demand.clone(), asked.map(|asked| asked.tab))
        };
        let (Some(demand), Some(tab)) = (demand, asked) else {
            return;
        };
        if demand.tab != tab {
            return;
        }
        let sent = self.requests.try_send(Request::BrowserPageAnswer {
            folder: self.folder.clone(),
            demand,
            id,
            picked,
        });
        if sent.is_ok() {
            let asked = {
                let mut visual = visual.borrow_mut();
                visual.answered = Some(id);
                visual.asked.take()
            };
            self.page_asked_no_more(asked, &focus, window, cx);
        }
    }

    /// The dialog over the page. Also notices a menu that closed without a
    /// choice.
    pub(super) fn render_page_request(
        &self,
        panel: &PanelId,
        tab: u64,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let surface = self.browser_surface.0.get(panel)?;
        let visual = surface.visual.borrow();
        let asked = visual.asked.as_ref().filter(|asked| asked.tab == tab)?;
        match &asked.shows {
            Shows::Dialog(dialog) => Some(dialog.clone().into_any_element()),
            Shows::Menu if !menu_shows(PICKER, window, cx) => {
                let asker = Asker {
                    canvas: cx.weak_entity(),
                    panel: panel.clone(),
                    id: asked.id,
                };
                let dismiss = canvas(
                    move |_, window, cx| {
                        window.defer(cx, move |window, cx| {
                            asker.answer(PageReply::Dismiss, window, cx);
                        });
                    },
                    |_, (), _, _| {},
                );
                Some(dismiss.absolute().size_0().into_any_element())
            }
            _ => None,
        }
    }

    fn choose_page_files(
        &self,
        asker: Asker,
        multiple: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let paths = match pending.await {
                Ok(Ok(Some(paths))) => paths,
                _ => Vec::new(),
            };
            let sizes = paths.clone();
            let fits = cx.background_spawn(async move { page_takes(&sizes) }).await;
            let _ = view.update_in(cx, |view, window, cx| {
                let picked = if paths.is_empty() || !fits {
                    PagePicked::Reply(PageReply::Dismiss)
                } else {
                    PagePicked::Files(paths)
                };
                view.answer_page(&asker.panel, asker.id, picked, window, cx);
                if !fits {
                    say_too_much(window, cx);
                }
            });
        })
        .detach();
    }
}

/// Files up to the bounds of a page. It gets no folders.
pub(super) fn page_takes(paths: &[PathBuf]) -> bool {
    let sizes: Option<Vec<u64>> = paths
        .iter()
        .map(|path| {
            let file = std::fs::metadata(path).ok()?;
            file.is_file().then_some(file.len())
        })
        .collect();
    paths.len() <= MAX_PAGE_FILES
        && sizes.is_some_and(|sizes| sizes.iter().sum::<u64>() <= MAX_PAGE_FILES_BYTES as u64)
}

pub(super) fn say_too_much(window: &mut Window, cx: &mut gpui_kit::App) {
    drop(window.prompt(
        PromptLevel::Info,
        "The page did not get these files",
        Some(&format!(
            "A page takes up to {MAX_PAGE_FILES} files at a time, {} MB together, and no folders.",
            MAX_PAGE_FILES_BYTES / 1024 / 1024
        )),
        &[PromptButton::ok("OK")],
        cx,
    ));
}

fn show_picker(
    asker: &Asker,
    ask: PageAsk,
    place: impl Fn(PageArea) -> Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let (at, label, groups) = match ask {
        PageAsk::Select {
            at,
            choices,
            multiple,
        } => (at, "Options", choice_rows(asker, &choices, multiple)),
        PageAsk::Color { at, value } => {
            let picker = cx.new(|cx| ColorPicker::new(asker.clone(), &value, window, cx));
            let row = MenuRow::control("browser-page-color", move |_, _| {
                picker.clone().into_any_element()
            });
            (at, "Color", vec![vec![row]])
        }
        PageAsk::Date { at, value, time } => {
            let picker = cx.new(|cx| DatePicker::new(asker.clone(), &value, time, window, cx));
            let row = MenuRow::control("browser-page-date", move |_, _| {
                picker.clone().into_any_element()
            });
            (at, "Date", vec![vec![row]])
        }
        PageAsk::Alert { .. }
        | PageAsk::Confirm { .. }
        | PageAsk::Prompt { .. }
        | PageAsk::Files { .. } => return,
    };
    let chooses = label == "Options";
    let menu = Menu {
        id: PICKER.into(),
        label: label.into(),
        groups,
        at: At::ButtonStart(place(at)),
    };
    if chooses {
        design::show_choices(menu, window, cx);
    } else {
        show_menu(menu, window, cx);
    }
}

/// A choice of a list of several adds or removes that one.
fn choice_rows(asker: &Asker, choices: &[PageChoice], multiple: bool) -> Vec<Vec<MenuRow>> {
    let selected: Rc<Vec<u32>> = Rc::new(
        choices
            .iter()
            .filter(|choice| choice.selected)
            .filter_map(|choice| choice.id)
            .collect(),
    );
    let rows = choices.iter().map(|choice| {
        let Some(id) = choice.id else {
            return MenuRow::note(choice.label.clone());
        };
        let (asker, selected) = (asker.clone(), Rc::clone(&selected));
        MenuRow::new(
            format!("browser-page-choice-{id}"),
            choice.label.clone(),
            move |_, window, cx| {
                asker.answer(
                    PageReply::Choose(chosen(&selected, id, multiple)),
                    window,
                    cx,
                );
            },
        )
        .checked(choice.selected)
        .enabled(choice.enabled)
    });
    vec![rows.collect()]
}

fn chosen(selected: &[u32], id: u32, multiple: bool) -> Vec<u32> {
    if !multiple {
        return vec![id];
    }
    let mut chosen: Vec<u32> = selected.iter().copied().filter(|one| *one != id).collect();
    if chosen.len() == selected.len() {
        chosen.push(id);
    }
    chosen
}

/// Closes the menu and answers.
fn pick(asker: &Asker, value: String, window: &mut Window, cx: &mut App) {
    let asker = asker.clone();
    window.defer(cx, move |window, cx| {
        asker.answer(PageReply::Text(value), window, cx);
    });
}

struct ColorPicker {
    asker: Asker,
    value: Entity<InputState>,
}

/// One row of shades and one of hues in two strengths.
const COLORS: [u32; 24] = [
    0x000000, 0x404040, 0x808080, 0xa6a6a6, 0xbfbfbf, 0xd9d9d9, 0xf2f2f2, 0xffffff, 0xe03131,
    0xf08c00, 0xfcc419, 0x2f9e44, 0x0c8599, 0x1971c2, 0x6741d9, 0xc2255c, 0xffc9c9, 0xffd8a8,
    0xffec99, 0xb2f2bb, 0x99e9f2, 0xa5d8ff, 0xd0bfff, 0xfcc2d7,
];

impl ColorPicker {
    fn new(asker: Asker, value: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let value = value.to_owned();
        let value = cx.new(|cx| InputState::new(window, cx).default_value(value));
        cx.subscribe_in(&value, window, |view, input, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && let Some(color) = hex_color(&input.read(cx).value())
            {
                pick(&view.asker, color, window, cx);
            }
        })
        .detach();
        Self { asker, value }
    }
}

/// `#rrggbb` of what the person typed, also without `#` or with three digits.
fn hex_color(text: &str) -> Option<String> {
    let digits = text.trim().trim_start_matches('#').to_lowercase();
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        6 => Some(format!("#{digits}")),
        3 => Some(
            digits
                .chars()
                .fold("#".into(), |all, digit| format!("{all}{digit}{digit}")),
        ),
        _ => None,
    }
}

impl Render for ColorPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.cate().app.border_subtle;
        div()
            .p_1()
            .flex()
            .flex_col()
            .gap_2()
            .children(COLORS.chunks(8).map(|row| {
                div().flex().gap_1().children(row.iter().map(|color| {
                    let value = format!("#{color:06x}");
                    div()
                        .id(SharedString::from(format!("browser-page-color-{value}")))
                        .role(Role::Button)
                        .aria_label(value.clone())
                        .size(ui_px(20.0))
                        .rounded(ui_px(4.0))
                        .border(crate::native_ui::design::HAIRLINE)
                        .border_color(border)
                        .bg(rgb(*color))
                        .cursor_pointer()
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            pick(&view.asker, value.clone(), window, cx);
                        }))
                }))
            }))
            .child(
                Input::new(&self.value)
                    .small()
                    .id("browser-page-color-value")
                    .aria_label("Color value"),
            )
    }
}

struct DatePicker {
    asker: Asker,
    chosen: Option<Date>,
    /// The first day of the month shown.
    month: Date,
    time: Option<Entity<InputState>>,
}

impl DatePicker {
    fn new(
        asker: Asker,
        value: &str,
        time: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (day, clock) = value.split_once('T').unwrap_or((value, ""));
        let chosen = day.parse::<Date>().ok();
        let shown = chosen.unwrap_or_else(|| jiff::Zoned::now().date());
        let clock = Some(clock)
            .filter(|clock| !clock.is_empty())
            .unwrap_or("12:00");
        let clock = clock.get(..5).unwrap_or("12:00").to_owned();
        Self {
            asker,
            chosen,
            month: shown.first_of_month(),
            time: time.then(|| cx.new(|cx| InputState::new(window, cx).default_value(clock))),
        }
    }

    fn turn(&mut self, months: i32, cx: &mut Context<Self>) {
        if let Ok(month) = self.month.checked_add(months.months()) {
            self.month = month;
            cx.notify();
        }
    }

    fn pick(&self, day: Date, window: &mut Window, cx: &mut Context<Self>) {
        let value = match &self.time {
            None => day.to_string(),
            Some(time) => match time.read(cx).value().trim().parse::<jiff::civil::Time>() {
                Ok(time) => format!("{day}T{:02}:{:02}", time.hour(), time.minute()),
                Err(_) => return,
            },
        };
        pick(&self.asker, value, window, cx);
    }
}

impl Render for DatePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.cate().app.clone();
        let first = i32::from(self.month.weekday().to_monday_zero_offset());
        let turn = |id: &'static str, label: &'static str, sign: &'static str, by: i32| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .px_2()
                .rounded(ui_px(4.0))
                .cursor_pointer()
                .hover(|style| style.bg(theme.hover))
                .child(sign)
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.turn(by, cx);
                }))
        };
        let title = self.month.strftime("%B %Y").to_string();
        let weeks = (0..6).map(|week| {
            div().flex().children((0..7).map(|weekday| {
                let offset = i64::from(week * 7 + weekday - first);
                let day = self
                    .month
                    .checked_add(offset.days())
                    .ok()
                    .filter(|day| day.month() == self.month.month());
                let cell = div()
                    .id(("browser-page-day", (week * 7 + weekday) as usize))
                    .size(ui_px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(ui_px(4.0));
                let Some(day) = day else {
                    return cell;
                };
                cell.role(Role::Button)
                    .aria_label(day.strftime("%B %-d, %Y").to_string())
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.hover))
                    .when(self.chosen == Some(day), |cell| {
                        cell.border(crate::native_ui::design::HAIRLINE)
                            .border_color(theme.text_primary)
                    })
                    .child(day.day().to_string())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.pick(day, window, cx);
                    }))
            }))
        });
        div()
            .p_1()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(ui_px(metrics::TEXT_XS))
            .text_color(theme.text_primary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(turn("browser-page-month-before", "Previous Month", "‹", -1))
                    .child(title)
                    .child(turn("browser-page-month-after", "Next Month", "›", 1)),
            )
            .child(
                div().flex().text_color(theme.text_muted).children(
                    ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
                        .map(|day| div().w(ui_px(28.0)).flex().justify_center().child(day)),
                ),
            )
            .children(weeks)
            .children(self.time.as_ref().map(|time| {
                Input::new(time)
                    .small()
                    .id("browser-page-time")
                    .aria_label("Time")
            }))
            .child(
                div()
                    .id("browser-page-date-clear")
                    .role(Role::Button)
                    .aria_label("Clear")
                    .px_2()
                    .py_1()
                    .rounded(ui_px(4.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.hover))
                    .child("Clear")
                    .on_click(cx.listener(|view, _, window, cx| {
                        cx.stop_propagation();
                        pick(&view.asker, String::new(), window, cx);
                    })),
            )
    }
}

/// `alert`, `confirm` or `prompt` over the page it belongs to.
struct PageDialog {
    asker: Asker,
    site: SharedString,
    message: SharedString,
    text: Option<Entity<InputState>>,
    cancels: bool,
    nav: ListNav,
    focus: FocusHandle,
}

impl Focusable for PageDialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.text {
            Some(text) => text.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl PageDialog {
    fn new(
        asker: Asker,
        site: SharedString,
        message: String,
        text: Option<String>,
        cancels: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = text.map(|text| {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx).default_value(text);
                input.select_all(window, cx);
                input
            });
            cx.subscribe_in(&input, window, |view, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.answer(view.nav.active.unwrap_or(0), window, cx);
                }
            })
            .detach();
            input
        });
        Self {
            asker,
            site,
            message: message.into(),
            text,
            cancels,
            nav: ListNav::at(0),
            focus: cx.focus_handle(),
        }
    }

    /// 0 is OK, 1 Cancel.
    fn answer(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let reply = match (index, &self.text) {
            (0, Some(text)) => PageReply::Text(text.read(cx).value().to_string()),
            (0, None) => PageReply::Accept,
            _ => PageReply::Dismiss,
        };
        let asker = self.asker.clone();
        window.defer(cx, move |window, cx| asker.answer(reply, window, cx));
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let plain = !event.keystroke.modifiers.modified();
        if plain && event.keystroke.key == "escape" {
            cx.stop_propagation();
            self.answer(1, window, cx);
            return;
        }
        // Typing and Enter belong to the field while it has the keyboard.
        let types = self
            .text
            .as_ref()
            .is_some_and(|text| text.read(cx).focus_handle(cx).is_focused(window));
        let moves = matches!(event.keystroke.key.as_str(), "up" | "down");
        if types && !moves {
            return;
        }
        cx.stop_propagation();
        // A held key that opened the dialog must not answer it.
        if event.is_held && event.keystroke.key == "enter" {
            return;
        }
        let enabled = vec![true; if self.cancels { 2 } else { 1 }];
        match self.nav.key(&event.keystroke, &enabled) {
            Some(ListKey::Pick(index)) => self.answer(index, window, cx),
            Some(ListKey::Moved) => cx.notify(),
            Some(ListKey::Into(_) | ListKey::Back) | None => {}
        }
    }
}

impl Render for PageDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.cate().app.clone();
        let short = !self.message.is_empty()
            && self.message.chars().count() <= SHORT
            && !self.message.contains('\n');
        let says: SharedString = format!("{} says", self.site).into();
        let title = if short {
            self.message.clone()
        } else {
            says.clone()
        };
        let detail = if short {
            Some(self.site.clone())
        } else {
            Some(self.message.clone()).filter(|message| !message.is_empty())
        };
        let buttons: &[&'static str] = if self.cancels {
            &["OK", "Cancel"]
        } else {
            &["OK"]
        };
        let rows = buttons.iter().enumerate().map(|(index, label)| {
            message_dialog::answer_row(index, *label, self.nav.active == Some(index), cx)
                .on_mouse_move(cx.listener(move |view, _, _, cx| {
                    if view.nav.active != Some(index) {
                        view.nav.active = Some(index);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.answer(index, window, cx);
                }))
        });
        let hints = div()
            .flex()
            .items_center()
            .gap_3()
            .border_t(crate::native_ui::design::HAIRLINE)
            .border_color(design::dialog_border())
            .px_4()
            .py(ui_px(6.0))
            .text_size(ui_px(11.5))
            .text_color(theme.text_muted)
            .child(message_dialog::key_hint("Enter", "Select".into(), cx))
            .child(message_dialog::key_hint("Esc", "Cancel".into(), cx));
        div()
            .id("browser-page-dialog")
            .absolute()
            .inset_0()
            .occlude()
            .bg(design::backdrop())
            .flex()
            .flex_col()
            .items_center()
            // A press beside the card gives it the keyboard.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    cx.stop_propagation();
                    view.focus_handle(cx).focus(window, cx);
                }),
            )
            .child(div().flex_none().h(relative(metrics::DIALOG_TOP)))
            .child(
                div()
                    .id("browser-page-dialog-card")
                    .role(Role::Dialog)
                    .aria_label(says)
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key))
                    .w(ui_px(WIDTH))
                    .max_w(relative(0.92))
                    .max_h(relative(0.76))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(ui_px(metrics::RADIUS_DIALOG))
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(design::dialog_border())
                    .bg(theme.surface[1])
                    .shadow_lg()
                    .child(
                        div()
                            .id("browser-page-dialog-title")
                            .role(Role::Label)
                            .aria_label(title.clone())
                            .px_4()
                            .pt_3()
                            .pb_1()
                            .text_size(ui_px(metrics::TEXT_TITLE))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(title),
                    )
                    .children(detail.map(|detail| {
                        div()
                            .id("browser-page-dialog-detail")
                            .role(Role::Label)
                            .aria_label(detail.clone())
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_4()
                            .pb_2()
                            .text_size(ui_px(metrics::TEXT_XS))
                            .text_color(theme.text_muted)
                            .child(detail)
                    }))
                    .children(self.text.as_ref().map(|text| {
                        div().flex_none().px(ui_px(6.0)).pb(ui_px(6.0)).child(
                            Input::new(text)
                                .small()
                                .id("browser-page-dialog-answer")
                                .aria_label("Answer"),
                        )
                    }))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(ui_px(2.0))
                            .px(ui_px(6.0))
                            .pb(ui_px(6.0))
                            .children(rows),
                    )
                    .child(hints.flex_none()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_replaces_the_one_before_or_joins_the_others() {
        assert_eq!(chosen(&[2], 5, false), [5]);
        assert_eq!(chosen(&[2, 3], 5, true), [2, 3, 5]);
        assert_eq!(chosen(&[2, 3], 3, true), [2]);
    }

    #[test]
    fn a_typed_color_is_taken_in_its_usual_forms() {
        assert_eq!(hex_color(" #1D67bb "), Some("#1d67bb".into()));
        assert_eq!(hex_color("fa0"), Some("#ffaa00".into()));
        assert_eq!(hex_color("#12"), None);
        assert_eq!(hex_color("red"), None);
    }
}
