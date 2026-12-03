use super::{
    bind_button_action,
    editor::{ObservedReplace, ObservedSaveSource},
};
use cate_model::{TextReplace, TextReplaceTarget, TextSearch, TextSearchOptions};
use cate_protocol::file_rpc::text::{MAX_QUERY_BYTES, MAX_SPLICE_BYTES, Replace};
use gpui_kit::{
    App, Context, Entity, EntityId, FocusHandle, Render, Window,
    base::{Disableable, Selectable},
    component::{
        ActiveTheme,
        button::Button,
        input::{EditorState, Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use std::{ops::Range, sync::Arc};

type ReplaceAction = dyn Fn(EntityId, ObservedReplace, &mut App);

pub(super) struct EditorFind {
    editor: Entity<EditorState>,
    focus: FocusHandle,
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    options: TextSearchOptions,
    matcher: Option<TextSearch>,
    /// The query does not compile as a regular expression.
    invalid: bool,
    text: Option<Arc<str>>,
    replacement_source: Option<ObservedSaveSource>,
    on_replace: Box<ReplaceAction>,
}

impl EditorFind {
    pub(super) fn new(
        editor: Entity<EditorState>,
        on_replace: impl Fn(EntityId, ObservedReplace, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Find in file"));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("Replace with"));
        let focus = cx.focus_handle();
        editor.update(cx, |editor, cx| {
            editor.set_selection_focus(Some(focus.clone()), cx)
        });
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&query, |view, _, event, cx| match event {
            InputEvent::PressEnter { shift, .. } => view.navigate(*shift, cx),
            InputEvent::Change => view.update_matcher(cx),
            _ => {}
        })
        .detach();
        cx.subscribe(&replacement, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            editor,
            focus,
            query,
            replacement,
            options: TextSearchOptions::default(),
            matcher: None,
            invalid: false,
            text: None,
            replacement_source: None,
            on_replace: Box::new(on_replace),
        }
    }

    pub(super) fn sync(
        &mut self,
        text: Option<Arc<str>>,
        replacement_source: Option<ObservedSaveSource>,
        cx: &mut Context<Self>,
    ) {
        let same_text = match (&self.text, &text) {
            (Some(previous), Some(current)) => Arc::ptr_eq(previous, current),
            (None, None) => true,
            _ => false,
        };
        if !same_text || self.replacement_source != replacement_source {
            self.text = text;
            self.replacement_source = replacement_source;
            cx.notify();
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |input, cx| input.focus(window, cx));
    }

    fn captured_text(&self, cx: &App) -> Option<&str> {
        let text = self.text.as_deref()?;
        // UTF-8 offsets from the capture are safe to apply only while the
        // editor displays those same bytes.
        (text == *self.editor.read(cx).text()).then_some(text)
    }

    fn update_matcher(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value();
        let compiled = (!query.is_empty() && query.len() <= MAX_QUERY_BYTES)
            .then(|| TextSearch::new(query.as_ref(), self.options));
        self.invalid = matches!(compiled, Some(Err(_)));
        self.matcher = compiled.and_then(Result::ok);
        cx.notify();
    }

    fn matching_query(&self, query: &str) -> Option<&TextSearch> {
        self.matcher
            .as_ref()
            .filter(|matcher| matcher.query() == query)
    }

    fn navigate(&self, backwards: bool, cx: &mut Context<Self>) {
        let Some(text) = self.captured_text(cx) else {
            return;
        };
        let query = self.query.read(cx).value();
        let Some(matcher) = self.matching_query(query.as_ref()) else {
            return;
        };
        let selection = self.editor.read(cx).selected_range();
        let found = if backwards {
            find_previous(matcher.matches(text), selection.start)
        } else {
            find_from_selection(matcher.matches(text), selection, false)
        };
        if let Some(found) = found {
            self.editor
                .update(cx, |state, cx| state.set_selected_range(found, cx));
        }
    }

    fn replacement_request(&self, all: bool, cx: &App) -> Option<ObservedReplace> {
        let text = self.captured_text(cx)?;
        let source = self.replacement_source.as_ref()?;
        let query = self.query.read(cx).value();
        let replacement = self.replacement.read(cx).value();
        if replacement.len() > MAX_SPLICE_BYTES {
            return None;
        }
        let matcher = self.matching_query(query.as_ref())?;
        let target = if all {
            matcher.matches(text).next()?;
            TextReplaceTarget::All
        } else {
            let selection = self.editor.read(cx).selected_range();
            let found = find_from_selection(matcher.matches(text), selection, true)?;
            TextReplaceTarget::One {
                start: u32::try_from(found.start).ok()?,
            }
        };
        Some(ObservedReplace {
            request: Replace {
                buffer: source.buffer,
                replace: TextReplace {
                    expected: source.expected.clone(),
                    query: query.to_string(),
                    replacement: replacement.to_string(),
                    target,
                    whole_word: self.options.whole_word,
                    ignore_case: self.options.ignore_case,
                    regex: self.options.regex,
                },
            },
            source: source.clone(),
        })
    }

    fn replace_button(&self, button: Button, all: bool, cx: &Context<Self>) -> Button {
        let observed = self.replacement_request(all, cx);
        bind_button_action(
            button.disabled(observed.is_none()),
            cx,
            move |view, _, cx| {
                if let Some(observed) = &observed
                    && view.replacement_request(all, cx).as_ref() == Some(observed)
                {
                    (view.on_replace)(cx.entity_id(), observed.clone(), cx);
                }
            },
        )
    }
}

impl Render for EditorFind {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.query.read(cx).value();
        let text = self.captured_text(cx);
        let matches = text
            .zip(self.matching_query(query.as_ref()))
            .map_or(0, |(text, matcher)| matcher.matches(text).count());
        let status = match (text.is_some(), query.is_empty(), matches) {
            (false, _, _) => Some("Waiting for the editor to sync".to_owned()),
            (_, true, _) => None,
            (_, _, _) if query.len() > MAX_QUERY_BYTES => Some("Find query is too long".to_owned()),
            (_, _, _) if self.invalid && self.options.regex => {
                Some("Invalid regular expression".to_owned())
            }
            (_, _, 0) => Some("No matches".to_owned()),
            (_, _, 1) => Some("1 match".to_owned()),
            (_, _, count) => Some(format!("{count} matches")),
        };
        let theme = cx.theme();
        div()
            .id("editor-find")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.query)
                                .id("editor-find-query")
                                .aria_label("Find in file"),
                        ),
                    )
                    .when_some(status, |row, status| {
                        row.child(
                            div()
                                .id("editor-find-status")
                                .role(gpui_kit::Role::Label)
                                .aria_label(status.clone())
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(status),
                        )
                    })
                    .child(bind_button_action(
                        Button::new("editor-find-whole-word")
                            .label("Whole Word")
                            .selected(self.options.whole_word),
                        cx,
                        |view, _, cx| {
                            view.options.whole_word = !view.options.whole_word;
                            view.update_matcher(cx);
                        },
                    ))
                    .child(bind_button_action(
                        Button::new("editor-find-match-case")
                            .label("Match Case")
                            .selected(!self.options.ignore_case),
                        cx,
                        |view, _, cx| {
                            view.options.ignore_case = !view.options.ignore_case;
                            view.update_matcher(cx);
                        },
                    ))
                    .child(bind_button_action(
                        Button::new("editor-find-regex")
                            .label("Use Regular Expression")
                            .selected(self.options.regex),
                        cx,
                        |view, _, cx| {
                            view.options.regex = !view.options.regex;
                            view.update_matcher(cx);
                        },
                    ))
                    .child(bind_button_action(
                        Button::new("editor-find-previous")
                            .label("Previous Match")
                            .disabled(matches == 0),
                        cx,
                        |view, _, cx| view.navigate(true, cx),
                    ))
                    .child(bind_button_action(
                        Button::new("editor-find-next")
                            .label("Next Match")
                            .disabled(matches == 0),
                        cx,
                        |view, _, cx| view.navigate(false, cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.replacement)
                                .id("editor-find-replacement")
                                .aria_label("Replace with"),
                        ),
                    )
                    .child(self.replace_button(
                        Button::new("editor-find-replace").label("Replace"),
                        false,
                        cx,
                    ))
                    .child(self.replace_button(
                        Button::new("editor-find-replace-all").label("Replace All"),
                        true,
                        cx,
                    )),
            )
    }
}

fn find_from_selection(
    mut matches: impl Iterator<Item = Range<usize>>,
    selection: Range<usize>,
    include_current: bool,
) -> Option<Range<usize>> {
    let first = matches.next()?;
    let eligible = |range: &Range<usize>| {
        (include_current && *range == selection) || range.start >= selection.end
    };
    if eligible(&first) {
        return Some(first);
    }
    matches.find(eligible).or(Some(first))
}

fn find_previous(
    matches: impl Iterator<Item = Range<usize>>,
    offset: usize,
) -> Option<Range<usize>> {
    let mut previous = None;
    let mut last = None;
    for range in matches {
        if range.end <= offset {
            previous = Some(range.clone());
        } else if previous.is_some() {
            break;
        }
        last = Some(range);
    }
    previous.or(last)
}

#[cfg(test)]
mod tests {
    use super::{find_from_selection, find_previous};
    use cate_model::find_text;

    #[test]
    fn next_wraps_and_replacing_respects_the_selected_utf8_match() {
        let text = "é猫 猫";
        let matches = || find_text(text, "猫");
        assert_eq!(find_from_selection(matches(), 0..0, false), Some(2..5));
        assert_eq!(find_from_selection(matches(), 2..5, false), Some(6..9));
        assert_eq!(find_from_selection(matches(), 6..9, false), Some(2..5));
        assert_eq!(find_from_selection(matches(), 6..9, true), Some(6..9));
        assert_eq!(find_from_selection(find_text(text, ""), 0..0, false), None);
    }

    #[test]
    fn previous_wraps_and_uses_the_same_non_overlapping_utf8_matches() {
        let text = "é猫 猫";
        let matches = || find_text(text, "猫");
        assert_eq!(find_previous(matches(), 2), Some(6..9));
        assert_eq!(find_previous(matches(), 6), Some(2..5));
        assert_eq!(find_previous(matches(), 9), Some(6..9));
        assert_eq!(find_previous(find_text(text, ""), 9), None);
        assert_eq!(find_previous(find_text("aaaaa", "aa"), 0), Some(2..4));
    }
}
