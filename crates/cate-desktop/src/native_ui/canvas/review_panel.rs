use super::{WorkspaceCanvas, items::shown_title};
use crate::native_ui::{
    review,
    review_session::{
        DiffState, ReviewAction, ReviewDisplay, ReviewOption, ReviewScreen, ReviewSource,
    },
    review_tree::{Folds, Row, RowKey, Tree, TreeKey, TreeStep},
    worker::Request,
};
use cate_model::{Operation, PanelId, PanelKind, REVIEW_DEFINITION, review::review_area};
use cate_protocol::agent_rpc::RecordedEdit;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, IntoElement, ListAlignment, ListOffset, ListState,
    Pixels, Subscription, Window,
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
    focus: Option<FocusHandle>,
    /// The row that takes the keys while the tree has them.
    cursor: Option<RowKey>,
}

impl Default for ReviewTree {
    fn default() -> Self {
        Self {
            input: None,
            tree: Arc::default(),
            shapes: Vec::new(),
            text_size: Pixels::ZERO,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            focus: None,
            cursor: None,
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

impl ReviewTree {
    /// Brings the row at `index` into view: the top of an open one, whose diff
    /// may be higher than the panel.
    fn reveal(&self, index: usize) {
        let shown = self.list.bounds_for_item(index).is_some_and(|row| {
            let view = self.list.viewport_bounds();
            row.top() >= view.top() && row.top() < view.bottom()
        });
        if self.tree.rows[index].open_edit().is_none() {
            self.list.scroll_to_reveal_item(index);
        } else if !shown {
            self.list.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: Pixels::ZERO,
            });
        }
    }
}

impl WorkspaceCanvas {
    /// The scope of a Review of a canvas area.
    fn reviewed_area(&self, panel: &PanelId) -> Option<String> {
        let id = review_area(self.document.panels.get(panel)?)?;
        Some(match self.document.find_area(&id) {
            Some((_, area)) => format!("Area: {}", shown_title(area)),
            None => "Removed area".into(),
        })
    }

    pub(super) fn render_review(&self, panel: &PanelId, cx: &Context<Self>) -> AnyElement {
        // Before its session: the panel's bar, and the wait where its changes
        // go.
        let waiting = ReviewScreen {
            panel: self.review.available.then(|| panel.clone()),
            layout_editable: self.review.layout_editable,
            loading: self.review.available,
            ..ReviewScreen::idle(self.review.available)
        };
        let screen = self
            .review
            .panel(panel)
            .filter(|screen| screen.panel.as_ref() == Some(panel))
            .unwrap_or(&waiting);
        let display = self.review_displays.get(panel);
        let search = self.review_search.get(panel).map(|search| &search.input);
        let mut trees = self.review_trees.borrow_mut();
        trees.retain(|id, _| self.document.panels.contains_key(id));
        let shown = trees.entry(panel.clone()).or_default();
        let focus = shown
            .focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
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
                    compact: self.document.placements().is_ok_and(|placements| {
                        matches!(
                            placements.get(panel),
                            Some(cate_model::Placement::Canvas { .. })
                        )
                    }),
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
                    area: self.reviewed_area(panel),
                    tree: &shown.tree,
                    list: &shown.list,
                    focus: &focus,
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
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let trees = self.review_trees.borrow();
        let row = trees
            .get(panel)
            .and_then(|shown| Some((shown, shown.tree.rows.get(index)?)));
        let (Some((shown, row)), Some(screen)) = (row, self.review.panel(panel)) else {
            return gpui_kit::Empty.into_any_element();
        };
        let focused = |focus: &FocusHandle| focus.is_focused(window);
        let place = |cursor: &RowKey| shown.tree.rows.iter().any(|row| row.key == *cursor);
        let active = match shown.cursor.as_ref().filter(|cursor| place(cursor)) {
            Some(cursor) => row.key == *cursor,
            None => index == 0,
        };
        let view = review::RowView {
            active: active && shown.focus.as_ref().is_some_and(focused),
            display: self.review_displays.get(panel),
            terminals: &self.review_terminals(),
        };
        review::render_row(panel, screen, &view, row, cx)
    }

    /// A key of the tree (Electron `ReviewTree` `navigate`).
    pub(in crate::native_ui) fn review_key(
        &mut self,
        panel: &PanelId,
        key: TreeKey,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = self.review_trees.get_mut().get_mut(panel) else {
            return;
        };
        let Some(step) = shown.tree.step(key, shown.cursor.as_ref()) else {
            return;
        };
        let (TreeStep::Move(index) | TreeStep::Toggle(index)) = step;
        let row = shown.tree.rows[index].key.clone();
        shown.cursor = Some(row.clone());
        shown.reveal(index);
        if step == TreeStep::Toggle(index) {
            self.review_action(panel.clone(), ReviewAction::Toggle(row));
        }
        cx.notify();
    }

    /// Opens or closes a row, which takes the keys from then on.
    pub(in crate::native_ui) fn press_review_row(
        &mut self,
        panel: &PanelId,
        row: &RowKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(shown) = self.review_trees.get_mut().get_mut(panel) {
            shown.cursor = Some(row.clone());
        }
        self.focus_review(panel, window, cx);
        self.review_action(panel.clone(), ReviewAction::Toggle(row.clone()));
        cx.notify();
    }

    /// "Refresh Review" while a Review panel is the focused one.
    pub(super) fn refresh_focused_review(
        &mut self,
        _: &review::RefreshReview,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.focused_panel().filter(|panel| {
            let record = self.document.panels.get(panel);
            record.is_some_and(|record| record.kind == PanelKind::Review)
        });
        match focused {
            Some(panel) => self.review_action(panel, ReviewAction::Refresh),
            None => cx.propagate(),
        }
    }

    fn focus_review(&mut self, panel: &PanelId, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.review_trees.get_mut().get(panel);
        if let Some(focus) = shown.and_then(|shown| shown.focus.clone()) {
            focus.focus(window, cx);
        }
    }

    pub(in crate::native_ui) fn review_action(&self, panel: PanelId, action: ReviewAction) {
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.review_search.remove(panel).is_some() {
            self.focus_review(panel, window, cx);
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

    pub(super) fn review_layout(&self, operations: Vec<Operation>) -> bool {
        self.review.layout_editable
            && self
                .requests
                .try_send(Request::ReviewLayout {
                    folder: self.folder.clone(),
                    operations,
                })
                .is_ok()
    }

    /// Whether a new Review panel was asked for.
    pub(super) fn create_review(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.review.layout_editable
            && self.create_panel(
                &REVIEW_DEFINITION,
                Default::default(),
                |view, operation| view.review_layout(vec![operation]),
                window,
                cx,
            )
    }
}
