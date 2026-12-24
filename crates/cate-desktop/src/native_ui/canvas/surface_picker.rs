//! New tabs and splits open the legacy "Open a surface" placeholder: a
//! surface panel listing the panel types it can become where it sits, each
//! with a one-letter key. A pick replaces the surface in place with a fresh
//! panel of that type. A tab bar's "+" adds one as a tab and its Split Right
//! button splits one beside the stack, enabled while the dock has room. An
//! empty main window shows the same choices under the logo.
//! Ported from the legacy SurfaceView, SurfaceChoiceList, NewTabButton and
//! EmptyDockChooser.

use super::{WorkspaceCanvas, tab_menu::PanelAction, window_dock::find_stack};
use crate::native_ui::{
    design::{
        self, ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, Tip, Tipped, show_menu, ui_px,
    },
    worker::Request,
};
use cate_model::{
    Axis, BROWSER_DEFINITION, CANVAS_DEFINITION, CanvasId, Dock, DockId, EDITOR_DEFINITION, NodeId,
    Operation, Panel, PanelDefinition, PanelId, PanelKind, PanelOpen, PanelRegistry, Placement,
    PlacementTarget, REVIEW_DEFINITION, SURFACE_DEFINITION, TERMINAL_DEFINITION, WindowId,
    WorktreeId, canvas::can_split_stack,
};
use gpui_kit::{
    AnyElement, Context, KeyDownEvent, MouseButton, Pixels, Point, Role, SharedString, Window,
    base::Button, component::Icon, div, prelude::*, px,
};
use std::sync::OnceLock;

impl WorkspaceCanvas {
    /// The types a surface can become where `panel` sits, in creation order.
    pub(super) fn surface_choices(&self, panel: &PanelId) -> Vec<&'static PanelDefinition> {
        let on_canvas = matches!(
            self.document
                .placements()
                .ok()
                .and_then(|mut placements| placements.remove(panel)),
            Some(Placement::Canvas { .. })
        );
        self.creatable(on_canvas)
    }

    /// The types this client can create, Review only while the workspace
    /// can show one.
    pub(super) fn creatable(&self, on_canvas: bool) -> Vec<&'static PanelDefinition> {
        creatable_surfaces(on_canvas, self.review.layout_editable)
    }

    /// Creates a fresh panel of `definition` at `target` and shows it in
    /// `shown_in`, in the checkout of `origin` when that one is ready. A new
    /// surface takes the picker keys.
    pub(super) fn create_in_dock(
        &mut self,
        definition: &'static PanelDefinition,
        target: PlacementTarget,
        shown_in: DockId,
        origin: Option<&PanelId>,
    ) -> Option<PanelId> {
        let epoch = self.editable_epoch().cloned()?;
        let suffix = nonce()?;
        let role = id_role(definition);
        let id = PanelId::new(format!("{role}-{suffix:032x}")).ok()?;
        let worktree = self
            .dock_state
            .spawn_worktree
            .clone()
            .unwrap_or_else(|| origin.and_then(|origin| self.ready_worktree(origin)));
        let operation = Operation::CreatePanel {
            id: id.clone(),
            panel: fresh_panel(definition, worktree)?,
            target,
        };
        let sent = self.send_dock_edit(epoch, operation);
        if !sent {
            return None;
        }
        self.active_tabs.insert(shown_in, id.clone());
        if definition.kind == PanelKind::Surface {
            self.terminal_focus = None;
            self.dock_state.surface_focus = Some(id.clone());
        }
        self.focus_when_opened(definition.kind, &id);
        Some(id)
    }

    /// A surface tab at the end of `stack`, beside the stack's shown tab.
    pub(super) fn add_surface_tab(&mut self, stack: &DockId, cx: &mut Context<Self>) {
        let Some((dock, _, _)) = self.stack_dock(stack) else {
            return;
        };
        let Some(Dock::Stack { panels, .. }) = find_stack(dock, stack) else {
            return;
        };
        let origin = self.active_tab(stack, panels).cloned();
        let index = panels.len();
        self.create_in_dock(
            &SURFACE_DEFINITION,
            PlacementTarget::Tab {
                stack: stack.clone(),
                index,
            },
            stack.clone(),
            origin.as_ref(),
        );
        cx.notify();
    }

    /// A surface beside `stack` on `axis`, in the checkout of `origin`.
    pub(super) fn split_with_surface(&mut self, stack: &DockId, axis: Axis, origin: &PanelId) {
        if !self.stack_can_split(stack, axis) {
            return;
        }
        let Some((new_stack, split)) = super::panel_drag::fresh_ids() else {
            return;
        };
        self.create_in_dock(
            &SURFACE_DEFINITION,
            PlacementTarget::Split {
                stack: stack.clone(),
                new_stack: new_stack.clone(),
                split,
                axis,
                ratio: 0.5,
                before: false,
            },
            new_stack,
            Some(origin),
        );
    }

    /// The dock holding `stack`, the canvas node holding it, and the size the
    /// dock lays out in.
    pub(super) fn stack_dock(&self, stack: &DockId) -> Option<(&Dock, Option<NodeId>, (f64, f64))> {
        let size = |bounds: gpui_kit::Bounds<gpui_kit::Pixels>| {
            (
                f64::from(bounds.size.width.as_f32()),
                f64::from(bounds.size.height.as_f32()),
            )
        };
        if let Some(dock) = self.main_dock()
            && find_stack(dock, stack).is_some()
        {
            return Some((dock, None, size(self.dock_state.root.get())));
        }
        if let Some(canvas) = self.canvas()
            && let Some((id, node)) = canvas
                .nodes
                .iter()
                .find(|(_, node)| find_stack(&node.dock, stack).is_some())
        {
            let strip = match node.dock {
                Dock::Split { .. } => self.dock_state.bars.grab_strip,
                Dock::Stack { .. } => 0.0,
            };
            return Some((
                &node.dock,
                Some(id.clone()),
                (node.rect.width - 2.0, node.rect.height - strip - 2.0),
            ));
        }
        self.document
            .windows
            .iter()
            .filter(|(id, _)| **id != WindowId::main())
            .find_map(|(id, window)| {
                let dock = window.dock.as_ref()?;
                find_stack(dock, stack)?;
                let bounds = self.dock_state.detached_content.get(id)?.bounds;
                Some((dock, None, size(bounds)))
            })
    }

    /// Whether `stack` has room for one more equal pane on `axis`.
    pub(super) fn stack_can_split(&self, stack: &DockId, axis: Axis) -> bool {
        self.stack_dock(stack)
            .is_some_and(|(dock, _, (width, height))| {
                can_split_stack(&self.document.panels, dock, stack, axis, width, height)
            })
    }

    /// The surface `panel` becomes a fresh panel of `definition`, in place.
    pub(super) fn pick_surface(
        &mut self,
        panel: &PanelId,
        definition: &'static PanelDefinition,
        cx: &mut Context<Self>,
    ) {
        let Some(epoch) = self.editable_epoch().cloned() else {
            return;
        };
        if self
            .document
            .panels
            .get(panel)
            .is_none_or(|record| record.kind != PanelKind::Surface)
            || !self
                .surface_choices(panel)
                .iter()
                .any(|choice| choice.kind == definition.kind)
        {
            return;
        }
        let worktree = self.ready_worktree(panel);
        let Some(replacement) = fresh_panel(definition, worktree) else {
            return;
        };
        let operation = Operation::ReplacePanel {
            id: panel.clone(),
            panel: replacement,
        };
        if !self.send_dock_edit(epoch, operation) {
            cx.notify();
            return;
        }
        if self.dock_state.surface_focus.as_ref() == Some(panel) {
            self.dock_state.surface_focus = None;
        }
        self.focus_when_opened(definition.kind, panel);
        cx.notify();
    }

    fn send_dock_edit(&mut self, epoch: cate_model::EpochId, operation: Operation) -> bool {
        let sent = self
            .requests
            .try_send(Request::DockLayout {
                folder: self.folder.clone(),
                epoch,
                operation: Box::new(operation),
            })
            .is_ok();
        self.layout_send_failed = !sent;
        sent
    }

    /// A choice key typed while a surface has the picker keys picks that
    /// type, like legacy SurfaceChoiceList.
    pub(super) fn surface_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.relation_drop_key(event, cx) {
            return true;
        }
        let modifiers = &event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return false;
        }
        if self.terminal_focus.is_some() || self.dock_state.tab_rename.is_some() {
            return false;
        }
        let panel = self.dock_state.surface_focus.clone();
        // Its chooser is in the main window; a detached one keeps its keys.
        if panel.is_none() && (!self.empty_window_shown() || self.is_detached(window)) {
            return false;
        }
        if let Some(panel) = &panel
            && self
                .document
                .panels
                .get(panel)
                .is_none_or(|record| record.kind != PanelKind::Surface)
        {
            self.dock_state.surface_focus = None;
            return false;
        }
        let choices = match &panel {
            Some(panel) => self.surface_choices(panel),
            None => self.creatable(false),
        };
        let keys = choice_keys(choices.iter().map(|definition| definition.label));
        let typed = event.keystroke.key.to_lowercase();
        let Some(index) = keys
            .iter()
            .position(|key| key.is_some_and(|key| typed == key.to_string()))
        else {
            return false;
        };
        match &panel {
            Some(panel) => self.pick_surface(panel, choices[index], cx),
            None => {
                let at = self.dock_state.root.get().center();
                self.pick_in_empty_window(choices[index], at, window, cx);
            }
        }
        cx.stop_propagation();
        true
    }

    /// The picker a surface shows: its choices as compact rows.
    pub(super) fn render_surface_picker(
        &self,
        panel: &PanelId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let background = cx.cate().app.surface[0];
        let target = panel.clone();
        let list = self.choice_list(
            &format!("surface-choice-{}", panel.as_str()),
            self.surface_choices(panel),
            move |view, definition, _, cx| view.pick_surface(&target, definition, cx),
            cx,
        );
        let focus = panel.clone();
        div()
            .id(format!("surface-{}", panel.as_str()))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .p_4()
            .bg(background)
            // A press in the picker gives it the keys.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    view.terminal_focus = None;
                    view.dock_state.surface_focus = Some(focus.clone());
                    view.focus.focus(window, cx);
                }),
            )
            .child(div().w_full().max_w(px(320.0)).m_auto().py_4().child(list))
            .into_any_element()
    }

    /// What an empty main window shows (legacy EmptyDockChooser): the logo
    /// and the panel types this client opens. A pick becomes the window's
    /// first tab. No grid: it would read as a canvas.
    pub(super) fn render_empty_window(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let (muted, background) = (theme.text_muted, theme.surface[0]);
        let list = self.choice_list(
            "empty-window-choice",
            self.creatable(false),
            |view, definition, window, cx| {
                view.pick_in_empty_window(definition, window.mouse_position(), window, cx);
            },
            cx,
        );
        div()
            .id("empty-window")
            .flex_1()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .p_4()
            .bg(background)
            .child(
                div()
                    .m_auto()
                    .relative()
                    .w_full()
                    .max_w(px(320.0))
                    .py_4()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(20.0))
                    .child(self.dock_state.tour_toolbar.track())
                    .child(design::logo(32.0, muted).opacity(0.6))
                    .child(list),
            )
            .into_any_element()
    }

    /// Opens `definition`, after asking at `at` in which checkout when there
    /// are several.
    fn pick_in_empty_window(
        &mut self,
        definition: &'static PanelDefinition,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let worktrees = self.worktree_choices(definition);
        if worktrees.is_empty() {
            return self.open_in_empty_window(definition, None, cx);
        }
        let choices = worktrees
            .into_iter()
            .enumerate()
            .map(|(index, (worktree, name))| {
                MenuRow::new(
                    format!("empty-window-worktree-{index}"),
                    name,
                    cx.listener(move |view, _: &Picked, _, cx| {
                        view.open_in_empty_window(definition, worktree.clone(), cx);
                    }),
                )
            })
            .collect();
        let menu = Menu {
            id: "empty-window-worktrees".into(),
            label: definition.label.into(),
            groups: vec![choices],
            at: At::Pointer(at),
        };
        show_menu(menu, window, cx);
    }

    /// A fresh panel of `definition` in `worktree` as the only tab of the
    /// empty main window.
    fn open_in_empty_window(
        &mut self,
        definition: &'static PanelDefinition,
        worktree: Option<WorktreeId>,
        cx: &mut Context<Self>,
    ) {
        if self.main_dock().is_some() {
            return;
        }
        let Some((stack, _)) = super::panel_drag::fresh_ids() else {
            return;
        };
        let target = PlacementTarget::Window {
            window: WindowId::main(),
            stack: stack.clone(),
        };
        self.in_checkout(Some(worktree), |view| {
            view.create_in_dock(definition, target, stack, None)
        });
        cx.notify();
    }

    /// The main window is empty and draws no canvas: its chooser takes the
    /// choice keys.
    fn empty_window_shown(&self) -> bool {
        self.main_dock().is_none() && self.canvas().is_none()
    }

    /// "Open a surface": one compact row per choice with its key, each a
    /// button that is disabled while the layout is read-only.
    pub(super) fn choice_list(
        &self,
        id: &str,
        choices: Vec<&'static PanelDefinition>,
        pick: impl Fn(&mut Self, &'static PanelDefinition, &mut Window, &mut Context<Self>)
        + Clone
        + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let (text, muted, hover, chip) = (
            theme.text_primary,
            theme.text_muted,
            theme.hover,
            theme.surface[2],
        );
        let editable = self.editable_epoch().is_some();
        let keys = choice_keys(choices.iter().map(|definition| definition.label));
        div()
            .id(SharedString::from(id.to_owned()))
            .role(Role::Group)
            .aria_label("Open a surface")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(choices.into_iter().zip(keys).map(|(definition, key)| {
                let pick = pick.clone();
                Button::new(SharedString::from(format!(
                    "{id}-{}",
                    definition.label.to_ascii_lowercase()
                )))
                .accessibility_label(definition.label)
                .disabled(!editable)
                .focusable(false)
                .w_full()
                .h(px(32.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .rounded_md()
                .text_xs()
                .text_color(text)
                .when(editable, |row| row.cursor_pointer())
                .hover(move |row| row.bg(hover))
                .styles(|styles| styles.disabled(|style| style.opacity(0.5)))
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    pick(view, definition, window, cx);
                }))
                .child(
                    design::icon(kind_glyph(definition.kind))
                        .size(px(14.0))
                        .text_color(muted),
                )
                .child(div().flex_1().truncate().child(definition.label))
                .children(key.map(|key| {
                    div()
                        .min_w(px(18.0))
                        .h(px(18.0))
                        .px_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .bg(chip)
                        .text_size(px(10.0))
                        .text_color(muted)
                        .child(key.to_ascii_uppercase().to_string())
                }))
            }))
            .into_any_element()
    }

    /// A tab bar's "+": a new surface tab in `stack`.
    pub(super) fn new_tab_button(
        &self,
        stack: &DockId,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.editable_epoch()?;
        let theme = &cx.cate().app;
        let (muted, text, rest, hover) = (
            theme.text_muted,
            theme.text_primary,
            theme.surface[2].opacity(0.45),
            theme.surface[2],
        );
        let side = if compact { 22.0 } else { 24.0 };
        let target = stack.clone();
        Some(
            div()
                .id(format!("dock-new-tab-{}", stack.as_str()))
                .role(Role::Button)
                .aria_label("New Tab")
                .tip("New Tab")
                .flex_none()
                .size(ui_px(side))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(super::node_dock::NODE_RADIUS - 3.0))
                .bg(rest)
                .text_color(muted)
                .cursor_pointer()
                .hover(move |button| button.bg(hover).text_color(text))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.add_surface_tab(&target, cx);
                }))
                .child(
                    design::icon(Glyph::Plus)
                        .size(ui_px(if compact { 12.0 } else { 13.0 }))
                        .text_color(muted),
                )
                .into_any_element(),
        )
    }

    /// A tab bar's Split Right, dimmed while the dock has no room for it.
    pub(super) fn split_right_button(
        &self,
        stack: &DockId,
        shown: Option<&PanelId>,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = shown?.clone();
        self.editable_epoch()?;
        let allowed = self.stack_can_split(stack, Axis::Horizontal);
        let theme = &cx.cate().app;
        let (muted, text, hover) = (theme.text_muted, theme.text_primary, theme.hover);
        let side = if compact { 20.0 } else { 24.0 };
        let target = stack.clone();
        Some(
            div()
                .id(format!("dock-split-right-{}", stack.as_str()))
                .role(Role::Button)
                .aria_label("Split Right")
                .tip(if allowed {
                    Tip::new("Split right").action(PanelAction::SplitRight.command())
                } else {
                    "Not enough space to split".into()
                })
                .flex_none()
                .size(ui_px(side))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(super::node_dock::NODE_RADIUS - 3.0))
                .text_color(muted)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(!allowed, |button| button.opacity(0.4))
                .when(allowed, |button| {
                    button
                        .cursor_pointer()
                        .hover(move |button| button.bg(hover).text_color(text))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.split_with_surface(&target, Axis::Horizontal, &shown);
                            cx.notify();
                        }))
                })
                .child(
                    Icon::default()
                        .path("icons/panel-right.svg")
                        .size(ui_px(if compact { 12.0 } else { 14.0 }))
                        .text_color(muted),
                )
                .into_any_element(),
        )
    }
}

pub(super) fn surface_registry() -> &'static PanelRegistry {
    static REGISTRY: OnceLock<PanelRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        PanelRegistry::new([
            &SURFACE_DEFINITION,
            &EDITOR_DEFINITION,
            &TERMINAL_DEFINITION,
            &BROWSER_DEFINITION,
            &CANVAS_DEFINITION,
            &REVIEW_DEFINITION,
        ])
        .expect("built-in panel definitions are valid")
    })
}

pub(super) fn creatable_surfaces(
    on_canvas: bool,
    review_editable: bool,
) -> Vec<&'static PanelDefinition> {
    surface_registry()
        .creatable(on_canvas)
        .into_iter()
        .filter(|definition| definition.kind != PanelKind::Review || review_editable)
        .collect()
}

pub(super) fn panel_opening(kind: PanelOpen) -> Option<&'static PanelDefinition> {
    surface_registry()
        .definitions()
        .find(|definition| definition.opens.contains(&kind))
}

/// A fresh record of `definition`: no state of its own, a new canvas for a
/// canvas panel, and `worktree` for types that run in a checkout.
pub(super) fn fresh_panel(
    definition: &'static PanelDefinition,
    worktree: Option<WorktreeId>,
) -> Option<Panel> {
    let canvas = match definition.kind {
        PanelKind::Canvas => Some(CanvasId::new(format!("canvas-{:032x}", nonce()?)).ok()?),
        _ => None,
    };
    Some(Panel {
        kind: definition.kind,
        title: definition.default_title.into(),
        canvas,
        worktree: worktree.filter(|_| definition.holds_worktree()),
        fields: Default::default(),
    })
}

/// The ID prefix of a new panel of `definition`: its label in lowercase with
/// every character an ID cannot hold as a hyphen ("Open a surface" becomes
/// "open-a-surface"; a space would make the whole ID invalid).
pub(super) fn id_role(definition: &PanelDefinition) -> String {
    definition
        .label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn nonce() -> Option<u128> {
    let mut bytes = [0; 16];
    cate_foundation::fill_random(&mut bytes).ok()?;
    Some(u128::from_le_bytes(bytes))
}

pub(super) fn kind_glyph(kind: PanelKind) -> Glyph {
    match kind {
        PanelKind::Terminal => Glyph::Terminal,
        PanelKind::Editor => Glyph::Files,
        PanelKind::Browser => Glyph::Globe,
        PanelKind::Review => Glyph::GitCompare,
        PanelKind::Canvas => Glyph::LayoutDashboard,
        PanelKind::Surface => Glyph::Plus,
    }
}

/// One key per label: the first of its letters or digits no earlier row has
/// taken (legacy `choiceKeys`).
pub(super) fn choice_keys<'a>(labels: impl IntoIterator<Item = &'a str>) -> Vec<Option<char>> {
    let mut taken = Vec::new();
    labels
        .into_iter()
        .map(|label| {
            let key = label
                .to_lowercase()
                .chars()
                .find(|c| (c.is_ascii_lowercase() || c.is_ascii_digit()) && !taken.contains(c));
            taken.extend(key);
            key
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_uses_the_git_compare_glyph() {
        assert!(matches!(kind_glyph(PanelKind::Review), Glyph::GitCompare));
    }

    #[test]
    fn each_choice_takes_its_first_free_letter() {
        assert_eq!(
            choice_keys(["Files", "Terminal", "Browser", "Canvas", "Review"]),
            [Some('f'), Some('t'), Some('b'), Some('c'), Some('r')]
        );
        assert_eq!(
            choice_keys(["Terminal", "Tab", "Ta", "T"]),
            [Some('t'), Some('a'), None, None]
        );
        assert_eq!(choice_keys(["2 Pane", "--"]), [Some('2'), None]);
    }

    #[test]
    fn every_creatable_type_gets_a_valid_panel_id() {
        for definition in [
            &SURFACE_DEFINITION,
            &TERMINAL_DEFINITION,
            &EDITOR_DEFINITION,
            &BROWSER_DEFINITION,
            &REVIEW_DEFINITION,
            &CANVAS_DEFINITION,
        ] {
            let id = format!("{}-{:032x}", id_role(definition), u128::MAX);
            assert!(PanelId::new(id).is_ok(), "{}", definition.label);
        }
        assert_eq!(id_role(&SURFACE_DEFINITION), "open-a-surface");
    }

    #[test]
    fn dock_panel_fixtures_use_the_native_choices_and_shared_chrome_metadata() {
        let fixtures = [
            (&EDITOR_DEFINITION, Glyph::Files),
            (&TERMINAL_DEFINITION, Glyph::Terminal),
            (&BROWSER_DEFINITION, Glyph::Globe),
            (&CANVAS_DEFINITION, Glyph::LayoutDashboard),
            (&REVIEW_DEFINITION, Glyph::GitCompare),
            (&SURFACE_DEFINITION, Glyph::Plus),
        ];
        let choices = creatable_surfaces(false, true);
        assert_eq!(choices.len() + 1, fixtures.len());
        for (choice, (definition, glyph)) in choices
            .into_iter()
            .chain([&SURFACE_DEFINITION])
            .zip(fixtures)
        {
            assert!(std::ptr::eq(choice, definition), "{}", definition.label);
            assert_eq!(kind_glyph(choice.kind), glyph);
            let record = fresh_panel(choice, None).unwrap();
            assert_eq!(record.title, definition.default_title);
            let mut stored = serde_json::to_value(&record).unwrap();
            let restored: Panel = serde_json::from_value(stored.clone()).unwrap();
            assert_eq!(restored, record);
            assert!(std::ptr::eq(
                super::super::panel_drag::definition(restored.kind),
                definition,
            ));

            // Fixtures can declare panel state, but their dock appearance is
            // always owned by the native view of that panel kind.
            stored["chrome"] = serde_json::json!({
                "worktreeChip": false,
                "flushTabBar": false,
                "floatingTabBar": false,
            });
            let error = serde_json::from_value::<Panel>(stored).unwrap_err();
            assert!(
                error.to_string().contains("unknown field `chrome`"),
                "{error}"
            );
        }
        assert!(SURFACE_DEFINITION.placeholder);
    }

    #[test]
    fn native_surface_actions_follow_creatable_definition_order_and_capability() {
        let kinds = |on_canvas, review_editable| {
            creatable_surfaces(on_canvas, review_editable)
                .into_iter()
                .map(|definition| definition.kind)
                .collect::<Vec<_>>()
        };
        use PanelKind::{Browser, Canvas, Editor, Review, Terminal};
        assert_eq!(
            kinds(false, true),
            [Editor, Terminal, Browser, Canvas, Review]
        );
        assert_eq!(kinds(true, true), [Editor, Terminal, Browser, Review]);
        assert_eq!(kinds(false, false), [Editor, Terminal, Browser, Canvas]);
        assert_eq!(kinds(true, false), [Editor, Terminal, Browser]);
    }

    #[test]
    fn legacy_dock_editor_inherits_the_checkout_of_its_near_terminal() {
        let checkout = cate_model::WorktreeId::new("source-checkout").unwrap();
        let terminal = fresh_panel(&TERMINAL_DEFINITION, Some(checkout.clone())).unwrap();
        let editor = fresh_panel(&EDITOR_DEFINITION, terminal.worktree).unwrap();
        assert_eq!(
            editor.worktree,
            Some(checkout),
            "the editor creation projection dropped the ready source checkout"
        );
    }

    #[test]
    fn fresh_panels_have_no_state_and_types_in_a_checkout_keep_it() {
        let worktree = cate_model::WorktreeId::new("checkout").unwrap();
        let terminal = fresh_panel(&TERMINAL_DEFINITION, Some(worktree.clone())).unwrap();
        assert_eq!(terminal.worktree, Some(worktree.clone()));
        assert_eq!(terminal.title, "Terminal");
        assert!(terminal.fields.is_empty() && terminal.canvas.is_none());
        let browser = fresh_panel(&BROWSER_DEFINITION, Some(worktree.clone())).unwrap();
        assert_eq!(browser.worktree, None);
        let canvas = fresh_panel(&CANVAS_DEFINITION, Some(worktree.clone())).unwrap();
        assert!(canvas.canvas.is_some() && canvas.worktree.is_none());
        // What the placeholder becomes works in the same checkout.
        let surface = fresh_panel(&SURFACE_DEFINITION, Some(worktree.clone())).unwrap();
        assert_eq!(surface.title, "Open a surface");
        assert_eq!(surface.worktree, Some(worktree));
    }
}
