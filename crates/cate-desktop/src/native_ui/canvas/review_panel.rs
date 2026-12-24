use super::WorkspaceCanvas;
use crate::native_ui::{
    review,
    review_session::{
        DiffState, ReviewAction, ReviewDisplay, ReviewOption, ReviewScreen, ReviewSource,
    },
    review_tree::{Folds, Row, RowKey, Tree},
    worker::Request,
};
use cate_model::{Operation, PanelId, PanelKind, REVIEW_DEFINITION};
use cate_protocol::agent_rpc::RecordedEdit;
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, ListAlignment, ListState, Pixels, Subscription,
    Window,
    component::{
        ActiveTheme,
        input::{InputEvent, InputState},
    },
    div,
    prelude::*,
    px,
};
use std::{collections::BTreeMap, sync::Arc};

/// How far beyond the panel rows are drawn.
const OVERDRAW: f32 = 200.0;

/// A Review panel's open search field.
pub(super) struct ReviewSearch {
    input: Entity<InputState>,
    _changes: Subscription,
}

/// What the rows of a Review panel are made of.
#[derive(PartialEq, Eq)]
struct TreeInput {
    records: Arc<Vec<Arc<RecordedEdit>>>,
    sources: Arc<Vec<ReviewSource>>,
    folds: Arc<Folds>,
    source: Option<PanelId>,
    query: Option<String>,
    terminals: BTreeMap<PanelId, String>,
}

impl TreeInput {
    fn tree(&self, screen: &ReviewScreen) -> Tree {
        let query = self.query.as_deref();
        Tree::new(
            screen.shown(),
            |record, file| {
                let title = review::title(&self.terminals, screen, record);
                review::file_matches(query, file, title)
            },
            self.source.is_some(),
            &self.folds,
        )
    }
}

/// What makes a row as high as it is.
type RowShape = (RowKey, Option<(ReviewDisplay, u32, DiffState)>);

/// The rows of a Review panel and where they are scrolled.
pub(super) struct ReviewTree {
    input: Option<TreeInput>,
    tree: Arc<Tree>,
    shapes: Vec<RowShape>,
    text_size: Pixels,
    list: ListState,
}

impl Default for ReviewTree {
    fn default() -> Self {
        Self {
            input: None,
            tree: Arc::default(),
            shapes: Vec::new(),
            text_size: Pixels::ZERO,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
        }
    }
}

impl ReviewTree {
    /// Follows `screen`. Rows that stay keep their place in the list.
    fn update(
        &mut self,
        screen: &ReviewScreen,
        query: Option<String>,
        terminals: &BTreeMap<PanelId, String>,
        display: ReviewDisplay,
        text_size: Pixels,
    ) {
        let input = TreeInput {
            records: Arc::clone(&screen.records),
            sources: Arc::clone(&screen.sources),
            folds: Arc::clone(&screen.folds),
            source: screen.source.clone(),
            query,
            terminals: terminals.clone(),
        };
        if self.input.as_ref() != Some(&input) {
            self.tree = Arc::new(input.tree(screen));
            self.input = Some(input);
        }
        let shape = |row: &Row| {
            let edit = row.open_edit()?;
            let diff = screen.diffs.get(&edit.key()).cloned().unwrap_or_default();
            Some((display, diff.page, diff.state))
        };
        let shapes: Vec<RowShape> = self
            .tree
            .rows
            .iter()
            .map(|row| (row.key.clone(), shape(row)))
            .collect();
        // The rows between the first and the last that came or went.
        let same = |(old, new): &(&RowShape, &RowShape)| old.0 == new.0;
        let head = self.shapes.iter().zip(&shapes).take_while(same).count();
        let tails = self.shapes[head..].iter().rev();
        let tail = tails
            .zip(shapes[head..].iter().rev())
            .take_while(same)
            .count();
        let (old, new) = (self.shapes.len() - tail, shapes.len() - tail);
        if (old, new) != (head, head) {
            self.list.splice(head..old, new - head);
        }
        let kept = (0..head)
            .map(|index| (index, index))
            .chain((old..self.shapes.len()).zip(new..));
        for (old, new) in kept {
            if self.shapes[old].1 != shapes[new].1 {
                self.list.remeasure_items(new..new + 1);
            }
        }
        self.shapes = shapes;
        if self.text_size != text_size {
            self.text_size = text_size;
            self.list.remeasure();
        }
    }
}

impl WorkspaceCanvas {
    pub(super) fn render_review(&self, panel: &PanelId, cx: &Context<Self>) -> AnyElement {
        let fallback = ReviewScreen::idle(self.review.available);
        let screen = self.review.panel(panel).unwrap_or(&fallback);
        let display = self.review_displays.get(panel);
        let search = self.review_search.get(panel).map(|search| &search.input);
        let mut trees = self.review_trees.borrow_mut();
        trees.retain(|id, _| self.document.panels.contains_key(id));
        let shown = trees.entry(panel.clone()).or_default();
        let text_size = cx.theme().font_size;
        let terminals = self.review_terminals();
        let query = review::query(search, cx);
        shown.update(screen, query, &terminals, display, text_size);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(review::render(
                panel,
                screen,
                &review::ReviewView {
                    display,
                    agents: self
                        .agents
                        .integrated()
                        .filter(|_| {
                            self.editable_epoch().is_some() && self.agents.starting.is_none()
                        })
                        .as_deref(),
                    search,
                    terminals: &terminals,
                    tree: &shown.tree,
                    list: &shown.list,
                },
                cx,
            ))
            .into_any_element()
    }

    /// The terminal panels that are open, with the names on their tabs.
    fn review_terminals(&self) -> BTreeMap<PanelId, String> {
        let panels = self.document.panels.iter();
        let terminals = panels.filter(|(_, record)| record.kind == PanelKind::Terminal);
        let named = terminals.map(|(id, record)| {
            let title = self.terminal_tab_title(id, &record.title);
            (id.clone(), title.into_owned())
        });
        named.collect()
    }

    /// The row at `index` of the panel's tree, which was updated last.
    pub(in crate::native_ui) fn render_review_row(
        &self,
        panel: &PanelId,
        index: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let trees = self.review_trees.borrow();
        let row = trees
            .get(panel)
            .and_then(|shown| shown.tree.rows.get(index));
        let (Some(row), Some(screen)) = (row, self.review.panel(panel)) else {
            return gpui_kit::Empty.into_any_element();
        };
        let view = review::RowView {
            display: self.review_displays.get(panel),
            terminals: &self.review_terminals(),
        };
        review::render_row(panel, screen, &view, row, cx)
    }

    pub(in crate::native_ui) fn review_action(&mut self, panel: PanelId, action: ReviewAction) {
        let _ = self.requests.try_send(Request::Review {
            folder: self.folder.clone(),
            panel,
            action,
        });
    }

    /// Legacy "Search files and terminals": opens the panel's filter field.
    pub(in crate::native_ui) fn open_review_search(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search files and terminals"));
        let changes = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.review_search.insert(
            panel.clone(),
            ReviewSearch {
                input,
                _changes: changes,
            },
        );
        cx.notify();
    }

    pub(in crate::native_ui) fn close_review_search(
        &mut self,
        panel: &PanelId,
        cx: &mut Context<Self>,
    ) {
        if self.review_search.remove(panel).is_some() {
            cx.notify();
        }
    }

    /// Legacy "Go to <terminal>": shows a review source's terminal panel.
    pub(in crate::native_ui) fn go_to_review_source(
        &mut self,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.document.panels.contains_key(panel) {
            self.show_panel(panel, window, cx);
        }
    }

    /// Flips one display option of this Review panel only.
    pub(in crate::native_ui) fn toggle_review_display(
        &mut self,
        panel: &PanelId,
        option: ReviewOption,
        cx: &mut Context<Self>,
    ) {
        self.review_displays.toggle(panel, option);
        cx.notify();
    }

    fn review_layout(&self, operation: Operation) -> bool {
        self.review.layout_editable
            && self
                .requests
                .try_send(Request::ReviewLayout {
                    folder: self.folder.clone(),
                    operation: Box::new(operation),
                })
                .is_ok()
    }

    /// Whether a new Review panel was asked for.
    pub(super) fn create_review(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.review.layout_editable
            && self.create_panel(
                &REVIEW_DEFINITION,
                Default::default(),
                Self::review_layout,
                window,
                cx,
            )
    }
}
