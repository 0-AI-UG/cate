//! "Custom model prices" (legacy UsagePriceOverrides): a table of the
//! workspace's per-model rates, edited as drafts and saved together. The
//! rates are the `usagePriceOverrides` workspace setting, observed through
//! the workspace settings owner; a save writes the whole table at once.
use super::{
    Request, UsageIntent, WorkspacesView, bind_button_action,
    design::{self, ActiveCateTheme, Glyph, metrics},
};
use crate::native_ui::workspace_settings::{
    SettingsViewer, WorkspaceSettingsIntent, WorkspaceSettingsScreen,
};
use cate_desktop::DesktopWorkspace;
use cate_protocol::agent_rpc::UsagePriceRate;
use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, Role, SharedString,
    StatefulInteractiveElement, Window,
    base::Disableable,
    component::input::{Input, InputState},
    div,
    prelude::*,
    px,
};
use std::{collections::BTreeMap, sync::Arc};

/// One row's change: a rate, or `None` to return the model to automatic
/// pricing.
type PriceEdit = (String, Option<UsagePriceRate>);
type Prices = BTreeMap<String, UsagePriceRate>;

#[derive(Clone)]
pub(in crate::native_ui) enum PriceIntent {
    Toggle,
    Save {
        scope: PriceScope,
        changes: Vec<PriceEdit>,
    },
}

/// The observed prices a table was built from.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::native_ui) struct PriceScope {
    generation: u64,
}

#[derive(Clone, PartialEq)]
struct Observation {
    scope: PriceScope,
    overrides: Arc<Prices>,
}

#[derive(Clone, Default, PartialEq)]
enum State {
    #[default]
    Connecting,
    Ready(Observation),
    Saving(Observation),
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct PriceScreen {
    pub(super) open: bool,
    state: State,
    /// The last save went through.
    saved: bool,
    /// Why the last save or read did not.
    error: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct PriceController {
    generation: u64,
    saving: bool,
    /// The runtime's prices as last confirmed.
    confirmed: Option<Prices>,
}

/// The rates of a `usagePriceOverrides` value; entries that are not a price
/// are left out.
fn overrides(value: &serde_json::Value) -> Prices {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(model, rate)| {
            let rate = serde_json::from_value::<UsagePriceRate>(rate.clone()).ok()?;
            rate.valid().then(|| (model.clone(), rate))
        })
        .collect()
}

impl PriceController {
    /// The workspace settings change `intent` asks for.
    pub(super) fn act(
        &mut self,
        screen: &mut PriceScreen,
        intent: PriceIntent,
    ) -> Option<WorkspaceSettingsIntent> {
        match intent {
            PriceIntent::Toggle => {
                screen.open = !screen.open;
                screen.saved = false;
                screen.error = None;
                if !screen.open {
                    screen.state = State::Connecting;
                }
                Some(WorkspaceSettingsIntent::Toggle(SettingsViewer::Prices))
            }
            PriceIntent::Save { scope, changes } => {
                let State::Ready(observed) = &screen.state else {
                    return None;
                };
                if !screen.open || observed.scope != scope || changes.is_empty() {
                    return None;
                }
                let mut next = (*observed.overrides).clone();
                for (model, rate) in changes {
                    match rate {
                        Some(rate) => next.insert(model, rate),
                        None => next.remove(&model),
                    };
                }
                let value = serde_json::to_value(next).ok()?;
                self.saving = true;
                screen.saved = false;
                screen.error = None;
                screen.state = State::Saving(observed.clone());
                Some(WorkspaceSettingsIntent::Set {
                    key: "usagePriceOverrides",
                    value,
                })
            }
        }
    }

    /// Follow the workspace settings. Returns whether the confirmed prices
    /// changed, which changes every cost.
    pub(super) fn observe(
        &mut self,
        screen: &mut PriceScreen,
        settings: &WorkspaceSettingsScreen,
    ) -> bool {
        let shown = settings.value("usagePriceOverrides").map(overrides);
        if self.saving && !settings.saving() {
            self.saving = false;
            match settings.error() {
                None => screen.saved = true,
                Some(error) => screen.error = Some(error),
            }
        }
        let mut changed = false;
        if !settings.saving() && shown != self.confirmed {
            changed = self.confirmed.is_some() && shown.is_some();
            self.confirmed = shown.clone();
        }
        let Some(shown) = shown.filter(|_| screen.open) else {
            screen.state = State::Connecting;
            return changed;
        };
        let observed = match &screen.state {
            State::Ready(observed) | State::Saving(observed) if *observed.overrides == shown => {
                observed.clone()
            }
            _ => {
                self.generation += 1;
                Observation {
                    scope: PriceScope {
                        generation: self.generation,
                    },
                    overrides: Arc::new(shown),
                }
            }
        };
        screen.state = if self.saving {
            State::Saving(observed)
        } else {
            State::Ready(observed)
        };
        changed
    }
}

/// The rate columns (legacy `USAGE_PRICE_FIELDS`); cache rates are optional.
const FIELDS: [(&str, bool); 4] = [
    ("Input", false),
    ("Output", false),
    ("Cache read", true),
    ("Cache write", true),
];

/// A table row being edited: a saved model's rates, or a new model.
#[derive(Clone)]
struct PriceRow {
    key: u64,
    /// The saved model this row edits; `None` for a new row.
    model: Option<String>,
    model_input: Option<Entity<InputState>>,
    cells: [Entity<InputState>; 4],
    /// Reset to automatic pricing when saved.
    removed: bool,
}

/// What one row asks for, read from its inputs.
#[derive(Clone, Debug, PartialEq)]
struct RowDraft {
    model: String,
    saved: bool,
    removed: bool,
    cells: [String; 4],
}

#[derive(Clone)]
pub(in crate::native_ui) struct PriceEditor {
    scope: PriceScope,
    rows: Vec<PriceRow>,
    next: u64,
}

impl PriceEditor {
    fn new(observed: &Observation, window: &mut Window, cx: &mut Context<WorkspacesView>) -> Self {
        let mut editor = Self {
            scope: observed.scope.clone(),
            rows: Vec::new(),
            next: 0,
        };
        for (model, rate) in observed.overrides.iter() {
            let values = rate_cells(rate);
            let cells =
                std::array::from_fn(|index| input(&values[index], placeholder(index), window, cx));
            editor.push(Some(model.clone()), None, cells);
        }
        editor
    }

    fn push(
        &mut self,
        model: Option<String>,
        model_input: Option<Entity<InputState>>,
        cells: [Entity<InputState>; 4],
    ) {
        self.rows.push(PriceRow {
            key: self.next,
            model,
            model_input,
            cells,
            removed: false,
        });
        self.next += 1;
    }

    fn add_row(&mut self, window: &mut Window, cx: &mut Context<WorkspacesView>) {
        let model = input("", "Model ID", window, cx);
        let cells = std::array::from_fn(|index| input("", placeholder(index), window, cx));
        model.update(cx, |state, cx| state.focus(window, cx));
        self.push(None, Some(model), cells);
    }

    fn drafts(&self, cx: &App) -> Vec<(u64, RowDraft)> {
        self.rows
            .iter()
            .map(|row| {
                let model = match (&row.model, &row.model_input) {
                    (Some(model), _) => model.clone(),
                    (None, Some(input)) => input.read(cx).value().to_string(),
                    (None, None) => String::new(),
                };
                let draft = RowDraft {
                    model,
                    saved: row.model.is_some(),
                    removed: row.removed,
                    cells: row
                        .cells
                        .each_ref()
                        .map(|cell| cell.read(cx).value().to_string()),
                };
                (row.key, draft)
            })
            .collect()
    }
}

fn input(
    value: &str,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> Entity<InputState> {
    let value = value.to_owned();
    let input = cx.new(|cx| {
        let mut state = InputState::new(window, cx).placeholder(placeholder);
        state.set_value(value, window, cx);
        state
    });
    cx.observe(&input, |_, _, cx| cx.notify()).detach();
    input
}

fn placeholder(field: usize) -> &'static str {
    if FIELDS[field].1 {
        "Input rate"
    } else {
        "0.00"
    }
}

fn rate_cells(rate: &UsagePriceRate) -> [String; 4] {
    let optional = |value: Option<f64>| value.map_or_else(String::new, |value| value.to_string());
    [
        rate.input_per_million.to_string(),
        rate.output_per_million.to_string(),
        optional(rate.cache_read_per_million),
        optional(rate.cache_write_per_million),
    ]
}

fn entered_rate(input: &str, output: &str, read: &str, write: &str) -> Option<UsagePriceRate> {
    let optional = |value: &str| {
        let value = value.trim();
        if value.is_empty() {
            Some(None)
        } else {
            value.parse().ok().map(Some)
        }
    };
    let rate = UsagePriceRate {
        input_per_million: input.trim().parse().ok()?,
        output_per_million: output.trim().parse().ok()?,
        cache_read_per_million: optional(read)?,
        cache_write_per_million: optional(write)?,
    };
    rate.valid().then_some(rate)
}

/// The changes the drafts make to the saved prices, or each blocked row's
/// error (legacy `usagePriceTableChanges`).
fn plan(
    saved: &BTreeMap<String, UsagePriceRate>,
    drafts: &[(u64, RowDraft)],
) -> (Vec<PriceEdit>, BTreeMap<u64, &'static str>) {
    let mut changes = Vec::new();
    let mut errors = BTreeMap::new();
    for (key, draft) in drafts {
        let model = draft.model.trim();
        if draft.saved && draft.removed {
            changes.push((model.to_owned(), None));
            continue;
        }
        let blank = draft.cells.iter().all(|cell| cell.trim().is_empty());
        if !draft.saved && model.is_empty() && blank {
            continue;
        }
        if !draft.saved {
            if model.is_empty() {
                errors.insert(*key, "Enter a model ID.");
                continue;
            }
            let repeated = drafts
                .iter()
                .filter(|(_, other)| other.model.trim() == model)
                .count()
                > 1;
            if saved.contains_key(model) || repeated {
                errors.insert(*key, "This model already has a row. Edit its prices there.");
                continue;
            }
        }
        let [input, output, read, write] = &draft.cells;
        let Some(rate) = entered_rate(input, output, read, write) else {
            let missing = FIELDS
                .iter()
                .zip(&draft.cells)
                .find(|((_, optional), cell)| !optional && cell.trim().is_empty());
            errors.insert(
                *key,
                match missing {
                    Some(((label, _), _)) if *label == "Input" => "Input is required.",
                    Some(_) => "Output is required.",
                    None => "Use non-negative numbers for prices.",
                },
            );
            continue;
        };
        if saved.get(model) != Some(&rate) {
            changes.push((model.to_owned(), Some(rate)));
        }
    }
    (changes, errors)
}

/// The "Custom model prices" dialog over the Usage view, while open.
pub(super) fn render(
    editor: &mut Option<PriceEditor>,
    screen: &PriceScreen,
    folder: &DesktopWorkspace,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> Option<AnyElement> {
    if !screen.open {
        *editor = None;
        return None;
    }
    let theme = cx.cate().app.clone();
    let observed = match &screen.state {
        State::Ready(observed) | State::Saving(observed) => Some(observed),
        _ => None,
    };
    match observed {
        Some(observed)
            if editor
                .as_ref()
                .is_none_or(|editor| editor.scope != observed.scope) =>
        {
            *editor = Some(PriceEditor::new(observed, window, cx));
        }
        Some(_) => {}
        None => *editor = None,
    }
    let saving = matches!(screen.state, State::Saving(_));
    let drafts = editor
        .as_ref()
        .map(|editor| editor.drafts(cx))
        .unwrap_or_default();
    let (changes, errors) = observed.map_or_else(Default::default, |observed| {
        plan(&observed.overrides, &drafts)
    });
    let failed = screen.error.is_some();
    let status = match &screen.state {
        State::Connecting => Some(
            screen
                .error
                .unwrap_or("Waiting for the workspace connection…")
                .to_owned(),
        ),
        State::Saving(_) => Some("Saving…".to_owned()),
        State::Ready(_) => match screen.error {
            Some(error) => Some(format!("Not saved · {error}")),
            None if screen.saved && changes.is_empty() => Some("Saved".to_owned()),
            None => None,
        },
    };
    let header_cell = |label: &'static str| {
        div()
            .flex_1()
            .min_w(px(72.0))
            .px_1()
            .text_size(px(metrics::TEXT_XS))
            .text_color(theme.text_muted)
            .child(label)
    };
    let add = {
        let enabled = observed.is_some() && !saving;
        bind_button_action(
            design::icon_button("usage-price-add", Glyph::Plus, "Add model price")
                .disabled(!enabled),
            cx,
            move |view, window, cx| {
                if let Some(editor) = view.usage_price_editor.as_mut() {
                    editor.add_row(window, cx);
                }
                cx.notify();
            },
        )
    };
    let header = div()
        .flex()
        .items_center()
        .gap_1()
        .py_1()
        .pl_3()
        .pr_1()
        .border_b_1()
        .border_color(theme.border_subtle)
        .child(
            div()
                .w(relative_width())
                .flex_none()
                .text_size(px(metrics::TEXT_XS))
                .text_color(theme.text_muted)
                .child("Model ID"),
        )
        .children(FIELDS.map(|(label, _)| header_cell(label)))
        .child(
            div()
                .w(px(56.0))
                .flex_none()
                .flex()
                .justify_end()
                .child(add),
        );
    let rows: Vec<AnyElement> = match editor.as_ref() {
        Some(editor) if !editor.rows.is_empty() => editor
            .rows
            .iter()
            .map(|row| {
                let error = errors.get(&row.key).copied().filter(|_| {
                    drafts
                        .iter()
                        .find(|(key, _)| *key == row.key)
                        .is_some_and(|(_, draft)| {
                            !draft.model.trim().is_empty()
                                || draft.cells.iter().any(|cell| !cell.is_empty())
                        })
                });
                price_row(row, error, saving, cx)
            })
            .collect(),
        _ => vec![
            div()
                .py_8()
                .text_center()
                .text_size(px(metrics::TEXT_MD))
                .text_color(theme.text_muted)
                .child(if observed.is_some() {
                    "No custom prices. Add a row to override automatic pricing."
                } else {
                    "This workspace’s prices are unavailable."
                })
                .into_any_element(),
        ],
    };
    let has_changes = !changes.is_empty();
    let discard = has_changes.then(|| {
        bind_button_action(
            design::button("usage-price-discard", "Discard changes").disabled(saving),
            cx,
            move |view, _, cx| {
                // Rebuild the rows from the saved prices.
                view.usage_price_editor = None;
                cx.notify();
            },
        )
    });
    let save = {
        let folder = folder.clone();
        let scope = editor.as_ref().map(|editor| editor.scope.clone());
        bind_button_action(
            design::primary_button(
                "usage-price-save",
                if saving { "Saving…" } else { "Save changes" },
            )
            .disabled(saving || !has_changes || !errors.is_empty()),
            cx,
            move |view, _, cx| {
                if let Some(scope) = scope.clone() {
                    send(
                        view,
                        &folder,
                        PriceIntent::Save {
                            scope,
                            changes: changes.clone(),
                        },
                        cx,
                    );
                }
            },
        )
    };
    let close = {
        let folder = folder.clone();
        bind_button_action(
            design::icon_button("usage-price-close", Glyph::Close, "Close model prices")
                .disabled(saving),
            cx,
            move |view, _, cx| send(view, &folder, PriceIntent::Toggle, cx),
        )
    };
    let dialog = div()
        .id("usage-prices-dialog")
        .role(Role::Dialog)
        .aria_label("Custom model prices")
        .w_full()
        .max_w(px(768.0))
        .max_h_full()
        .flex()
        .flex_col()
        .gap_4()
        .p_5()
        .rounded(px(metrics::RADIUS_LG))
        .border_1()
        .border_color(theme.border_strong)
        .bg(theme.surface[1])
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(metrics::TEXT_TITLE))
                        .text_color(theme.text_primary)
                        .child("Custom model prices"),
                )
                .child(close),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .justify_between()
                .gap_2()
                .text_size(px(metrics::TEXT_XS))
                .text_color(theme.text_muted)
                .child("Prices apply to all past and future usage in this workspace.")
                .child("USD / million tokens"),
        )
        .child(
            div()
                .id("usage-price-table")
                .role(Role::Table)
                .aria_label("Custom model prices")
                .flex()
                .flex_col()
                .min_h_0()
                .overflow_y_scroll()
                .rounded(px(metrics::RADIUS_LG))
                .border_1()
                .border_color(theme.border_subtle)
                .child(header)
                .children(rows),
        )
        .child(
            div()
                .text_size(px(metrics::TEXT_XS))
                .text_color(theme.text_muted)
                .child("Blank cache rates use the input price. Enter 0 for free tokens."),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("usage-price-status")
                        .flex_1()
                        .role(Role::Status)
                        .text_size(px(metrics::TEXT_XS))
                        .text_color(if failed {
                            theme.git_deleted
                        } else {
                            theme.text_muted
                        })
                        .children(status),
                )
                .children(discard)
                .child(save),
        );
    Some(
        div()
            .id("usage-prices-overlay")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme.scrim)
            .flex()
            .items_center()
            .justify_center()
            .p_8()
            .child(dialog)
            .into_any_element(),
    )
}

fn relative_width() -> gpui_kit::DefiniteLength {
    gpui_kit::relative(0.34)
}

fn price_row(
    row: &PriceRow,
    error: Option<&'static str>,
    saving: bool,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let label = row.model.clone().unwrap_or_else(|| "new model".into());
    let model: AnyElement = match (&row.model, &row.model_input) {
        (_, Some(input)) => Input::new(input)
            .id(SharedString::from(format!("usage-price-model-{}", row.key)))
            .aria_label("New model ID")
            .disabled(saving)
            .into_any_element(),
        (Some(model), None) => div()
            .pt_1()
            .text_size(px(metrics::TEXT_MD))
            .text_color(if row.removed {
                theme.text_muted
            } else {
                theme.text_primary
            })
            .when(row.removed, |label| label.line_through())
            .child(model.clone())
            .into_any_element(),
        (None, None) => div().into_any_element(),
    };
    let cells: Vec<AnyElement> = if row.removed {
        vec![
            div()
                .flex_1()
                .px_1()
                .pt_1()
                .text_size(px(metrics::TEXT_MD))
                .text_color(theme.text_muted)
                .child("Automatic pricing after saving")
                .into_any_element(),
        ]
    } else {
        FIELDS
            .iter()
            .zip(&row.cells)
            .enumerate()
            .map(|(index, ((field, _), cell))| {
                div()
                    .flex_1()
                    .min_w(px(72.0))
                    .px_1()
                    .child(
                        Input::new(cell)
                            .id(SharedString::from(format!(
                                "usage-price-{}-{index}",
                                row.key
                            )))
                            .aria_label(format!("{field} price for {label}"))
                            .disabled(saving),
                    )
                    .into_any_element()
            })
            .collect()
    };
    let key = row.key;
    let (glyph_label, toggle) = match (row.model.is_some(), row.removed) {
        (false, _) => ("Remove row", None),
        (true, false) => ("Reset to automatic", Some(true)),
        (true, true) => ("Undo reset", Some(false)),
    };
    let action = if row.model.is_none() {
        design::icon_button(
            SharedString::from(format!("usage-price-remove-{key}")),
            Glyph::Close,
            glyph_label,
        )
    } else {
        design::button(
            SharedString::from(format!("usage-price-reset-{key}")),
            if row.removed { "Undo" } else { "Reset" },
        )
        .tooltip(glyph_label)
    };
    let action = bind_button_action(action.disabled(saving), cx, move |view, _, cx| {
        if let Some(editor) = view.usage_price_editor.as_mut() {
            match toggle {
                Some(removed) => {
                    if let Some(row) = editor.rows.iter_mut().find(|row| row.key == key) {
                        row.removed = removed;
                    }
                }
                None => editor.rows.retain(|row| row.key != key),
            }
        }
        cx.notify();
    });
    div()
        .flex()
        .flex_col()
        .py_1p5()
        .pl_3()
        .pr_1()
        .border_b_1()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .items_start()
                .gap_1()
                .child(div().w(relative_width()).flex_none().child(model))
                .children(cells)
                .child(
                    div()
                        .w(px(56.0))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(action),
                ),
        )
        .when_some(error, |row, error| {
            row.child(
                div()
                    .id(SharedString::from(format!("usage-price-error-{key}")))
                    .role(Role::Alert)
                    .mt_1()
                    .text_size(px(metrics::TEXT_XS))
                    .text_color(theme.git_deleted)
                    .child(error),
            )
        })
        .into_any_element()
}

fn send(
    view: &mut WorkspacesView,
    folder: &DesktopWorkspace,
    intent: PriceIntent,
    cx: &mut Context<WorkspacesView>,
) {
    view.request(
        Request::HistoricalUsage {
            folder: folder.clone(),
            intent: UsageIntent::Prices(intent),
        },
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_rate_fields_distinguish_missing_cache_rates_from_zero() {
        let rate = entered_rate(" 2 ", "0", "", "0").unwrap();
        assert_eq!(rate.input_per_million, 2.0);
        assert_eq!(rate.output_per_million, 0.0);
        assert_eq!(rate.cache_read_per_million, None);
        assert_eq!(rate.cache_write_per_million, Some(0.0));
        for (input, read) in [
            ("", ""),
            ("NaN", ""),
            ("-1", ""),
            ("2", "invalid"),
            ("2", "inf"),
        ] {
            assert!(entered_rate(input, "1", read, "").is_none());
        }
    }

    #[test]
    fn the_price_table_saves_edited_reset_and_new_rows_and_blocks_bad_ones() {
        let rate = |input| UsagePriceRate {
            input_per_million: input,
            output_per_million: 10.0,
            cache_read_per_million: None,
            cache_write_per_million: None,
        };
        let saved = BTreeMap::from([
            ("kept".to_owned(), rate(1.0)),
            ("edited".to_owned(), rate(1.0)),
            ("reset".to_owned(), rate(1.0)),
        ]);
        let row = |model: &str, saved: bool, removed: bool, input: &str| RowDraft {
            model: model.into(),
            saved,
            removed,
            cells: [input.into(), "10".into(), String::new(), String::new()],
        };
        let drafts = vec![
            (0, row("kept", true, false, "1")),
            (1, row("edited", true, false, "2.5")),
            (2, row("reset", true, true, "1")),
            (3, row(" new-model ", false, false, "3")),
            // A blank new row is ignored.
            (
                4,
                RowDraft {
                    model: String::new(),
                    saved: false,
                    removed: false,
                    cells: Default::default(),
                },
            ),
        ];
        let (changes, errors) = plan(&saved, &drafts);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            changes,
            vec![
                ("edited".to_owned(), Some(rate(2.5))),
                ("reset".to_owned(), None),
                ("new-model".to_owned(), Some(rate(3.0))),
            ]
        );
        let (_, errors) = plan(
            &saved,
            &[
                (0, row("kept", false, false, "1")),
                (1, row("", false, false, "1")),
                (2, row("fresh", false, false, "")),
                (3, row("other", false, false, "-1")),
            ],
        );
        assert_eq!(
            errors,
            BTreeMap::from([
                (0, "This model already has a row. Edit its prices there."),
                (1, "Enter a model ID."),
                (2, "Input is required."),
                (3, "Use non-negative numbers for prices."),
            ])
        );
    }

    fn settings(prices: &Prices, saving: bool) -> WorkspaceSettingsScreen {
        WorkspaceSettingsScreen::shown(
            [(
                "usagePriceOverrides".to_owned(),
                serde_json::to_value(prices).unwrap(),
            )]
            .into_iter()
            .collect(),
            saving,
        )
    }

    #[test]
    fn a_save_writes_the_whole_table_and_reports_once_it_is_confirmed() {
        let rate = |input| UsagePriceRate {
            input_per_million: input,
            output_per_million: 10.0,
            cache_read_per_million: None,
            cache_write_per_million: None,
        };
        let saved = BTreeMap::from([
            ("kept".to_owned(), rate(1.0)),
            ("reset".to_owned(), rate(1.0)),
        ]);
        let mut controller = PriceController::default();
        let mut screen = PriceScreen::default();
        assert!(matches!(
            controller.act(&mut screen, PriceIntent::Toggle),
            Some(WorkspaceSettingsIntent::Toggle(SettingsViewer::Prices))
        ));
        assert!(!controller.observe(&mut screen, &settings(&saved, false)));
        let State::Ready(observed) = screen.state.clone() else {
            panic!("prices shown")
        };
        let Some(WorkspaceSettingsIntent::Set { key, value }) = controller.act(
            &mut screen,
            PriceIntent::Save {
                scope: observed.scope.clone(),
                changes: vec![
                    ("reset".to_owned(), None),
                    ("new".to_owned(), Some(rate(3.0))),
                ],
            },
        ) else {
            panic!("a save writes the setting")
        };
        assert_eq!(key, "usagePriceOverrides");
        let written = overrides(&value);
        assert_eq!(
            written,
            BTreeMap::from([
                ("kept".to_owned(), rate(1.0)),
                ("new".to_owned(), rate(3.0))
            ])
        );
        // The catalog accepts what the table writes.
        assert!(
            cate_model::settings::SettingsTable::workspace()
                .validate("usagePriceOverrides", &value)
        );
        assert!(!controller.observe(&mut screen, &settings(&written, true)));
        assert!(matches!(screen.state, State::Saving(_)));
        assert!(controller.observe(&mut screen, &settings(&written, false)));
        assert!(screen.saved);
        // A stale table cannot save over newer prices.
        assert!(
            controller
                .act(
                    &mut screen,
                    PriceIntent::Save {
                        scope: observed.scope,
                        changes: vec![("kept".to_owned(), None)],
                    },
                )
                .is_none()
        );
    }
}
