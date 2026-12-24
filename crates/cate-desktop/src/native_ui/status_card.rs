//! The card that says why a workspace cannot be used and offers what helps
//! (Electron `StatusCard`): what is wrong, the actions as a list, and the
//! technical details on request. Reconnecting is one quiet line of the same.

use super::{
    WorkspacesView,
    design::{
        self, ActiveCateTheme, Glyph, digit_of, kbd,
        list_nav::{ListKey, ListNav},
        metrics::{RADIUS, RADIUS_DIALOG, TEXT_MD, TEXT_TITLE, TEXT_XS},
        ui_px,
    },
};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    ParentElement, Role, SharedString, Styled, Window,
    component::{ActiveTheme, Sizable, spinner::Spinner},
    div,
    prelude::*,
    px, relative,
};
use std::rc::Rc;

type Run = Rc<dyn Fn(&mut WorkspacesView, &mut Window, &mut Context<WorkspacesView>)>;

/// One row of the card.
#[derive(Clone)]
pub(super) struct StatusAction {
    id: &'static str,
    label: SharedString,
    run: Run,
}

impl StatusAction {
    pub fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        run: impl Fn(&mut WorkspacesView, &mut Window, &mut Context<WorkspacesView>) + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            run: Rc::new(run),
        }
    }
}

/// How far something is (Electron `InstallProgressView`): what happens, a
/// bar, and the figures.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Progress {
    /// None when the title says it.
    pub label: Option<String>,
    /// From 0 to 1; None while it is not known.
    pub share: Option<f32>,
    pub detail: Option<String>,
}

/// What the card says and offers.
#[derive(Clone, Default)]
pub(super) struct Status {
    pub title: SharedString,
    pub message: Option<String>,
    /// Shown under the message (an incompatible runtime's versions).
    pub lines: Vec<String>,
    /// The original diagnostic, shown only on request.
    pub details: Option<String>,
    /// What went wrong last time.
    pub failure: Option<String>,
    /// How far Cate is.
    pub progress: Option<Progress>,
    /// Cate is at work: nothing is asked of the person.
    pub busy: bool,
    /// One quiet line instead of a card.
    pub compact: bool,
    /// The first action ends work or covers what the person was typing in, so
    /// Enter picks it only once a row was chosen.
    pub deliberate: bool,
    /// Said beside the keys (Electron's dialog footer).
    pub note: Option<&'static str>,
    /// The main one first.
    pub actions: Vec<StatusAction>,
}

/// The keyboard and the disclosure of the card on screen.
pub(super) struct StatusCard {
    pub focus: FocusHandle,
    /// Everything the window shows while a workspace opens. What has the
    /// keyboard and is not in here is gone from the window.
    pub frame: FocusHandle,
    /// The title and actions this state belongs to; none while no card shows.
    shown: Option<String>,
    nav: ListNav,
    expanded: bool,
    copied: bool,
}

impl StatusCard {
    pub fn new(cx: &mut Context<WorkspacesView>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            frame: cx.focus_handle(),
            shown: None,
            nav: ListNav::default(),
            expanded: false,
            copied: false,
        }
    }

    /// Starts over when another card shows. True then.
    pub fn follow(&mut self, status: Option<&Status>) -> bool {
        let shown = status.map(|status| {
            let labels = status.actions.iter().map(|action| action.label.as_ref());
            [status.title.as_ref()]
                .into_iter()
                .chain(labels)
                .collect::<Vec<_>>()
                .join("\n")
        });
        if self.shown == shown {
            return false;
        }
        self.shown = shown;
        self.nav = match status {
            Some(status) if !status.deliberate && !status.actions.is_empty() => ListNav::at(0),
            _ => ListNav::default(),
        };
        self.expanded = false;
        self.copied = false;
        true
    }

    /// The row this key picks.
    fn key(&mut self, event: &KeyDownEvent, rows: usize) -> Option<ListKey> {
        let key = event.keystroke.key.as_str();
        // What was typed into the workspace a moment ago must not pick.
        let picks = key == "enter" || key.parse::<usize>().is_ok();
        if picks && (event.is_held || self.nav.active.is_none()) {
            return None;
        }
        self.nav.key(&event.keystroke, &vec![true; rows])
    }
}

/// The bar with what happens and how far it is.
pub(super) fn progress_view(title: &str, progress: &Progress, cx: &App) -> AnyElement {
    let theme = &cx.cate().app;
    let percent = (progress.share).map(|share| format!("{}%", (share * 100.0).round()));
    let value = percent.clone().or_else(|| progress.detail.clone());
    let figures = (percent.is_some() || progress.detail.is_some()).then(|| {
        div()
            .flex()
            .justify_between()
            .gap_3()
            .text_color(theme.text_muted)
            .child(progress.detail.clone().unwrap_or_default())
            .children(percent)
    });
    div()
        .id("install-progress")
        .role(Role::ProgressIndicator)
        .aria_label(progress.label.clone().unwrap_or_else(|| title.to_owned()))
        .when_some(value, |view, value| view.aria_value(value))
        .flex()
        .flex_col()
        .gap(ui_px(10.0))
        .py_2()
        .text_size(ui_px(TEXT_XS))
        .text_color(theme.text_secondary)
        .children(progress.label.clone())
        .child(
            div()
                .h(ui_px(4.0))
                .w_full()
                .rounded_full()
                .overflow_hidden()
                .bg(theme.surface[3])
                .children(progress.share.map(|share| {
                    div()
                        .h_full()
                        .w(relative(share.clamp(0.0, 1.0)))
                        .rounded_full()
                        .bg(theme.accent)
                })),
        )
        .children(figures)
        .into_any_element()
}

/// The one quiet line, also for a window that offers no actions.
pub(super) fn quiet_line(
    title: SharedString,
    message: Option<String>,
    more: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = &cx.cate().app;
    div()
        .min_h(ui_px(32.0))
        .min_w_0()
        .flex()
        .items_center()
        .gap(ui_px(10.0))
        .px(ui_px(10.0))
        .child(Spinner::new().with_size(px(14.0)))
        .child(
            div()
                .flex_none()
                .text_size(ui_px(TEXT_MD))
                .text_color(theme.text_primary)
                .child(title),
        )
        .children(message.map(|message| {
            div()
                .id("connection-status-message")
                .role(Role::Label)
                .aria_label(message.clone())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(ui_px(TEXT_XS))
                .text_color(theme.text_muted)
                .child(message)
        }))
        .children(more)
        .into_any_element()
}

/// The surface of the card and of the line.
pub(super) fn surface(width: f32, cx: &App) -> gpui_kit::Div {
    div()
        .w(ui_px(width))
        .max_w(relative(0.92))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(ui_px(RADIUS_DIALOG))
        .border_1()
        .border_color(design::dialog_border())
        .bg(cx.cate().app.surface[1])
        .shadow_lg()
}

impl WorkspacesView {
    pub(super) fn status_card(&self, status: &Status, cx: &Context<Self>) -> AnyElement {
        let theme = cx.cate().app.clone();
        let card = &self.status_card;
        let actions = Rc::new(status.actions.clone());
        let enabled = vec![true; actions.len()];
        let rows = actions.iter().enumerate().map(|(index, action)| {
            let run = Rc::clone(&action.run);
            let active = card.nav.active == Some(index);
            let digit = digit_of(index, &enabled).filter(|_| card.nav.active.is_some());
            self.status_row(action.id, action.label.clone(), active, cx)
                .on_mouse_move(cx.listener(move |view, _, _, cx| {
                    if view.status_card.nav.active != Some(index) {
                        view.status_card.nav.active = Some(index);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    run(view, window, cx);
                }))
                .children(digit.map(|digit| kbd(digit.to_string(), cx)))
        });
        let rows = div()
            .flex()
            .flex_col()
            .gap(px(1.0))
            .children(rows)
            .into_any_element();
        let details = status
            .details
            .clone()
            .filter(|_| !status.compact || card.expanded)
            .map(|details| self.status_details(details, status.compact, cx));
        let content = if status.compact {
            let more = status.details.is_some().then(|| {
                design::icon_button(
                    "connection-technical-details",
                    if card.expanded {
                        Glyph::ChevronDown
                    } else {
                        Glyph::ChevronRight
                    },
                    "Technical details",
                )
            });
            let more = more.map(|button| {
                super::bind_button_action(button, cx, |view, _, cx| view.toggle_details(cx))
                    .into_any_element()
            });
            surface(400.0, cx)
                .p(ui_px(6.0))
                .child(quiet_line(
                    status.title.clone(),
                    status.message.clone(),
                    more,
                    cx,
                ))
                .children(details)
                .child(rows)
        } else {
            surface(380.0, cx)
                .child(
                    div()
                        .px_4()
                        .pt_3()
                        .pb_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(status.busy, |line| {
                            line.child(Spinner::new().with_size(px(14.0)))
                        })
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(ui_px(TEXT_TITLE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_primary)
                                .child(status.title.clone()),
                        ),
                )
                .children(status.message.clone().map(|message| {
                    div()
                        .id("connection-status-message")
                        .role(Role::Label)
                        .aria_label(message.clone())
                        .px_4()
                        .pb_2()
                        .whitespace_normal()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(message)
                }))
                .children(status.lines.iter().enumerate().map(|(index, line)| {
                    div()
                        .id(("connection-status-line", index))
                        .role(Role::Label)
                        .aria_label(line.clone())
                        .px_4()
                        .pb_1()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(line.clone())
                }))
                .children(status.failure.clone().map(|failure| {
                    div()
                        .id("connection-status-failure")
                        .role(Role::Alert)
                        .aria_label(failure.clone())
                        .px_4()
                        .pb_1()
                        .whitespace_normal()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(cx.theme().danger)
                        .child(failure)
                }))
                .children((status.progress.as_ref()).map(|progress| {
                    div()
                        .px_4()
                        .pb_1()
                        .child(progress_view(&status.title, progress, cx))
                }))
                .child(
                    div()
                        .px(ui_px(6.0))
                        .pb(ui_px(6.0))
                        .child(rows)
                        .children(details),
                )
                .children((!actions.is_empty()).then(|| hints(actions.len(), status.note, cx)))
        };
        content
            .id("connection-status-card")
            .role(Role::Group)
            .aria_label(status.title.clone())
            .track_focus(&card.focus)
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                match view.status_card.key(event, actions.len()) {
                    Some(ListKey::Pick(index)) => {
                        cx.stop_propagation();
                        let run = Rc::clone(&actions[index].run);
                        run(view, window, cx);
                    }
                    Some(_) => {
                        cx.stop_propagation();
                        cx.notify();
                    }
                    None => {}
                }
            }))
            .into_any_element()
    }

    fn status_row(
        &self,
        id: &'static str,
        label: SharedString,
        active: bool,
        cx: &Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let theme = &cx.cate().app;
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .rounded(ui_px(RADIUS))
            .px(ui_px(10.0))
            .py_1()
            .text_size(ui_px(TEXT_MD))
            .text_color(theme.text_primary)
            .cursor_pointer()
            .when(active, |row| row.bg(theme.hover).aria_active_descendant())
            .hover(|row| row.bg(theme.hover))
            .child(div().flex_1().truncate().child(label))
    }

    fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.status_card.expanded = !self.status_card.expanded;
        cx.notify();
    }

    fn status_details(&self, details: String, compact: bool, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let card = &self.status_card;
        let copied = details.clone();
        let copy = self
            .status_row(
                "copy-connection-diagnostic",
                if card.copied {
                    "Copied"
                } else {
                    "Copy diagnostic"
                }
                .into(),
                false,
                cx,
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                view.status_card.copied = true;
                cx.notify();
            }));
        let full = card.expanded.then(|| {
            div()
                .id("connection-diagnostic")
                .role(Role::Label)
                .aria_label(details.clone())
                .mx(ui_px(10.0))
                .my_1()
                .max_h(ui_px(160.0))
                .overflow_y_scroll()
                .rounded(ui_px(RADIUS))
                .bg(theme.text_primary.opacity(0.04))
                .p(ui_px(10.0))
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(ui_px(11.0))
                .text_color(theme.text_secondary)
                .whitespace_normal()
                .child(details)
        });
        let section = div().flex().flex_col().gap(px(1.0));
        if compact {
            return section.child(copy).children(full).into_any_element();
        }
        section
            .child(
                div()
                    .px(ui_px(10.0))
                    .pt_2()
                    .pb_1()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("Technical details"),
            )
            .child(copy)
            .child(
                self.status_row(
                    "connection-technical-details",
                    if card.expanded {
                        "Hide full text"
                    } else {
                        "Show full text"
                    }
                    .into(),
                    false,
                    cx,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    cx.stop_propagation();
                    view.toggle_details(cx);
                })),
            )
            .children(full)
            .into_any_element()
    }
}

/// The keys the list takes.
fn hints(rows: usize, note: Option<&'static str>, cx: &App) -> impl IntoElement {
    let hint = |key: String, label: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(ui_px(6.0))
            .child(kbd(key, cx))
            .child(label)
    };
    div()
        .flex()
        .items_center()
        .gap_3()
        .border_t_1()
        .border_color(design::dialog_border())
        .px_4()
        .py(ui_px(6.0))
        .text_size(ui_px(11.5))
        .text_color(cx.cate().app.text_muted)
        .when(rows > 1, |hints| {
            hints.child(hint("\u{2191}\u{2193}".into(), "Navigate"))
        })
        .child(hint("Enter".into(), "Select"))
        .when(rows > 1, |hints| {
            hints.child(hint(format!("1\u{2013}{}", rows.min(9)), "Pick"))
        })
        .children(note.map(|note| div().flex_1().text_right().truncate().child(note)))
}
