//! The "Create new worktree…" form (legacy `CreateWorktreeForm`): a name and
//! what the worktree starts from, a branch or an open pull request, picked
//! from a searchable list. The worktree lifecycle session does the work.

use super::super::WorkspaceCanvas;
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, Tipped, ui_px},
    repository::file_path_label,
    worktree_lifecycle::{BasesScreen, WorktreeBusy, WorktreeIntent},
};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{OpenPullRequest, StartWorktreeRequest, WorktreeBase, WorktreeBases},
};
use gpui_kit::{
    AnyElement, Context, Entity, KeyDownEvent, MouseButton, Role, ScrollHandle, SharedString,
    Subscription, Window,
    base::{Disableable, Selectable},
    component::{
        Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        spinner::Spinner,
    },
    div,
    prelude::*,
};

/// The open form.
pub(super) struct CreateForm {
    name: Entity<InputState>,
    filter: Entity<InputState>,
    picking: bool,
    /// Remote branches show once asked for or searched.
    remote: bool,
    /// The row the arrow keys are on, counting only those that can be picked.
    highlighted: usize,
    scroll: ScrollHandle,
    choice: Option<Choice>,
    _events: [Subscription; 2],
}

/// What the person picked; without one, the branch new work starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Branch(FilePath),
    PullRequest(OpenPullRequest),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pick {
    Choice(Choice),
    ShowRemote,
}

/// A row of the list; one without a pick is a heading.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    label: String,
    pick: Option<Pick>,
    checked: bool,
}

/// As `git branch -a` names it.
fn branch_label(name: &FilePath) -> String {
    let label = file_path_label(name);
    label
        .strip_prefix("refs/heads/")
        .or_else(|| label.strip_prefix("refs/"))
        .map_or_else(|| label.clone(), str::to_owned)
}

/// The branch a new one starts from without a pick.
fn default_branch(bases: &WorktreeBases) -> Option<&FilePath> {
    bases.default.as_ref().or(bases.branches.current.as_ref())
}

fn picker_rows(
    bases: &WorktreeBases,
    filter: &str,
    remote_shown: bool,
    choice: Option<&Choice>,
) -> Vec<Row> {
    let filter = filter.to_lowercase();
    let matches = |text: &str| text.to_lowercase().contains(&filter);
    let heading = |label: &str| Row {
        label: label.into(),
        pick: None,
        checked: false,
    };
    let current = match choice {
        Some(Choice::Branch(name)) => Some(name),
        Some(Choice::PullRequest(_)) => None,
        None => default_branch(bases),
    };
    let branches = |remote: bool| -> Vec<Row> {
        let branches = bases.branches.branches.iter();
        branches
            .filter(|branch| branch.remote == remote)
            .map(|branch| Row {
                label: branch_label(&branch.name),
                checked: current == Some(&branch.name),
                pick: Some(Pick::Choice(Choice::Branch(branch.name.clone()))),
            })
            .filter(|row| matches(&row.label))
            .collect()
    };
    let mut rows = Vec::new();
    let local = branches(false);
    if !local.is_empty() {
        rows.push(heading("Local"));
        rows.extend(local);
    }
    let remote = branches(true);
    if !remote.is_empty() {
        rows.push(heading("Remote"));
        if remote_shown || !filter.is_empty() {
            rows.extend(remote);
        } else {
            rows.push(Row {
                label: format!("Show {} remote branches", remote.len()),
                pick: Some(Pick::ShowRemote),
                checked: false,
            });
        }
    }
    let mut pulls = bases
        .pull_requests
        .iter()
        .filter(|pull| {
            matches(&format!(
                "#{} {} {} {}",
                pull.number, pull.title, pull.branch, pull.author
            ))
        })
        .map(|pull| Row {
            label: match pull.fork {
                true => format!("#{} {} · {}", pull.number, pull.title, pull.author),
                false => format!("#{} {}", pull.number, pull.title),
            },
            checked: matches!(choice, Some(Choice::PullRequest(chosen)) if chosen.number == pull.number),
            pick: Some(Pick::Choice(Choice::PullRequest(pull.clone()))),
        })
        .peekable();
    if pulls.peek().is_some() {
        rows.push(heading("Pull requests"));
        rows.extend(pulls);
    }
    rows
}

/// What Start asks for, or none while a name is missing.
fn request(name: &str, choice: Option<&Choice>) -> Option<StartWorktreeRequest> {
    let (name, from) = match choice {
        Some(Choice::PullRequest(pull)) => {
            (pull.branch.as_str(), WorktreeBase::PullRequest(pull.number))
        }
        Some(Choice::Branch(branch)) => (name.trim(), WorktreeBase::Branch(branch.clone())),
        None => (name.trim(), WorktreeBase::Default),
    };
    (!name.is_empty()).then(|| StartWorktreeRequest {
        name: name.to_owned(),
        from,
    })
}

impl WorkspaceCanvas {
    pub(super) fn begin_worktree_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editable_epoch().is_none() {
            return;
        }
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("What are you working on?"));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches & PRs…"));
        let named = cx.subscribe_in(&name, window, |view, input, event, _, cx| {
            match event {
                InputEvent::PressEnter { .. } if view.create_form(input).is_some() => {
                    view.submit_worktree_create(cx);
                }
                // Start depends on the name.
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        let filtered = cx.subscribe_in(&filter, window, |view, input, event, _, cx| {
            let menu = &mut view.dock_state.worktree_menu;
            if matches!(event, InputEvent::Change)
                && let Some(form) = menu.create.as_mut().filter(|form| &form.filter == input)
            {
                form.highlighted = 0;
                cx.notify();
            }
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        self.terminal_focus = None;
        let menu = &mut self.dock_state.worktree_menu;
        menu.create = Some(CreateForm {
            name,
            filter,
            picking: false,
            remote: false,
            highlighted: 0,
            scroll: ScrollHandle::new(),
            choice: None,
            _events: [named, filtered],
        });
        self.send_worktree_intent(WorktreeIntent::LoadBases { fetch: false });
        cx.notify();
    }

    fn create_form(&self, name: &Entity<InputState>) -> Option<&CreateForm> {
        let form = self.dock_state.worktree_menu.create.as_ref()?;
        (&form.name == name).then_some(form)
    }

    fn submit_worktree_create(&mut self, cx: &mut Context<Self>) {
        let menu = &self.dock_state.worktree_menu;
        let Some(form) = menu
            .create
            .as_ref()
            .filter(|_| menu.lifecycle.busy.is_none())
        else {
            return;
        };
        let name = form.name.read(cx).value();
        if let Some(request) = request(name.as_ref(), form.choice.as_ref()) {
            self.send_worktree_intent(WorktreeIntent::Create(request));
            cx.notify();
        }
    }

    fn close_worktree_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock_state.worktree_menu.create = None;
        self.focus_worktree_menu(window, cx);
        cx.notify();
    }

    fn toggle_base_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.dock_state.worktree_menu.create.as_mut() else {
            return;
        };
        form.picking = !form.picking;
        form.highlighted = 0;
        let field = if form.picking {
            form.filter
                .update(cx, |input, cx| input.set_value("", window, cx));
            form.filter.clone()
        } else {
            form.name.clone()
        };
        field.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn pick_base(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.dock_state.worktree_menu.create.as_mut() else {
            return;
        };
        match pick {
            Pick::ShowRemote => {
                form.remote = true;
                cx.notify();
            }
            Pick::Choice(choice) => {
                form.choice = Some(choice);
                self.toggle_base_picker(window, cx);
            }
        }
    }

    fn base_rows(&self, form: &CreateForm, cx: &Context<Self>) -> Vec<Row> {
        let bases = &self.dock_state.worktree_menu.lifecycle.bases;
        let filter = form.filter.read(cx).value();
        bases.list.as_ref().map_or_else(Vec::new, |list| {
            picker_rows(list, filter.as_ref(), form.remote, form.choice.as_ref())
        })
    }

    /// Escape closes the list, then the form. The arrows and Enter work the
    /// list from its filter.
    fn create_form_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.dock_state.worktree_menu.create.as_ref() else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" if form.picking => self.toggle_base_picker(window, cx),
            "escape" => self.close_worktree_create(window, cx),
            key @ ("up" | "down" | "enter") if form.picking => {
                let rows = self.base_rows(form, cx);
                let picks: Vec<_> = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(row, entry)| Some((row, entry.pick.clone()?)))
                    .collect();
                let last = picks.len().saturating_sub(1);
                let at = form.highlighted.min(last);
                let next = match key {
                    "up" => at.checked_sub(1).unwrap_or(last),
                    "down" if at == last => 0,
                    "down" => at + 1,
                    _ => {
                        if let Some((_, pick)) = picks.into_iter().nth(at) {
                            self.pick_base(pick, window, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                };
                if let Some(form) = self.dock_state.worktree_menu.create.as_mut() {
                    form.highlighted = next;
                    if let Some((row, _)) = picks.get(next) {
                        form.scroll.scroll_to_item(*row);
                    }
                }
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_worktree_create(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = &self.dock_state.worktree_menu;
        let form = menu.create.as_ref()?;
        let creating = menu.lifecycle.busy == Some(WorktreeBusy::Creating);
        let muted = cx.cate().app.text_muted;
        let name = form.name.read(cx).value();
        let ready = request(name.as_ref(), form.choice.as_ref()).is_some();
        let (start, glyph) = match &form.choice {
            Some(Choice::PullRequest(_)) => ("Check out pull request", Glyph::GitPullRequest),
            _ => ("Start", Glyph::GitBranch),
        };
        let subject: AnyElement = match &form.choice {
            Some(Choice::PullRequest(pull)) => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(format!("#{} {}", pull.number, pull.title))
                .into_any_element(),
            _ => Input::new(&form.name)
                .small()
                .disabled(creating)
                .aria_label("What are you working on?")
                .into_any_element(),
        };
        let field = div()
            .flex()
            .items_center()
            .gap_1()
            .child(design::icon(glyph).size(ui_px(12.0)).text_color(muted))
            .child(div().flex_1().min_w_0().flex().child(subject))
            .child(bind_button_action(
                Button::new("canvas-worktree-create-submit")
                    .ghost()
                    .xsmall()
                    .icon(design::icon(Glyph::Check))
                    .loading(creating)
                    .tip(start)
                    .accessibility_label(start)
                    .disabled(creating || !ready),
                cx,
                |view, _, cx| {
                    cx.stop_propagation();
                    view.submit_worktree_create(cx);
                },
            ))
            .child(bind_button_action(
                Button::new("canvas-worktree-create-cancel")
                    .ghost()
                    .xsmall()
                    .icon(design::icon(Glyph::Close))
                    .tip("Cancel")
                    .accessibility_label("Cancel"),
                cx,
                |view, window, cx| {
                    cx.stop_propagation();
                    view.close_worktree_create(window, cx);
                },
            ));
        let base = match &form.choice {
            Some(Choice::PullRequest(pull)) => {
                format!("reviewing #{} {}", pull.number, pull.branch)
            }
            Some(Choice::Branch(name)) => format!("based on {}", branch_label(name)),
            None => {
                let list = menu.lifecycle.bases.list.as_ref();
                let current = list.and_then(|list| default_branch(list));
                format!(
                    "based on {}",
                    current.map_or_else(|| "HEAD".into(), branch_label)
                )
            }
        };
        let picker = bind_button_action(
            Button::new("canvas-worktree-base")
                .ghost()
                .xsmall()
                .label(base.clone())
                .accessibility_label(base)
                .dropdown_caret(true)
                .selected(form.picking)
                .disabled(creating),
            cx,
            |view, window, cx| {
                cx.stop_propagation();
                view.toggle_base_picker(window, cx);
            },
        );
        Some(
            div()
                .id("canvas-worktree-create-form")
                .role(Role::Group)
                .aria_label("Create new worktree")
                .p_1()
                .flex()
                .flex_col()
                .gap_1()
                .text_xs()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(Self::create_form_key))
                .child(field)
                .child(div().flex().child(picker))
                .when(form.picking, |card| {
                    card.child(self.render_base_picker(form, &menu.lifecycle.bases, cx))
                })
                .into_any_element(),
        )
    }

    fn render_base_picker(
        &self,
        form: &CreateForm,
        bases: &BasesScreen,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let (muted, hover, border, danger) = (
            theme.text_muted,
            theme.hover,
            theme.border_subtle,
            theme.git_deleted,
        );
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                design::icon(Glyph::Search)
                    .size(ui_px(12.0))
                    .text_color(muted),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&form.filter)
                        .xsmall()
                        .aria_label("Filter branches and pull requests"),
                ),
            )
            .child(bind_button_action(
                Button::new("canvas-worktree-base-refresh")
                    .ghost()
                    .xsmall()
                    .icon(design::icon(Glyph::RefreshCw))
                    .loading(bases.loading)
                    .tip("Refresh branches and pull requests")
                    .accessibility_label("Refresh branches and pull requests"),
                cx,
                |view, _, cx| {
                    cx.stop_propagation();
                    view.send_worktree_intent(WorktreeIntent::LoadBases { fetch: true });
                    cx.notify();
                },
            ));
        let rows = self.base_rows(form, cx);
        let picks = rows.iter().filter(|row| row.pick.is_some()).count();
        let highlighted = form.highlighted.min(picks.saturating_sub(1));
        let empty = rows.is_empty() && bases.list.is_some();
        let waiting = bases.list.is_none() && bases.loading;
        let mut place = 0;
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let Some(pick) = row.pick else {
                    return div()
                        .px_2()
                        .pt_1()
                        .text_color(muted)
                        .child(row.label)
                        .into_any_element();
                };
                let here = place == highlighted;
                place += 1;
                let label = SharedString::from(row.label);
                div()
                    .id(("canvas-worktree-base-row", index))
                    .role(Role::ListBoxOption)
                    .aria_label(label.clone())
                    .aria_selected(row.checked)
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(ui_px(3.0))
                    .rounded_md()
                    .cursor_pointer()
                    .when(here, |row| row.bg(hover))
                    .hover(|row| row.bg(hover))
                    .when(
                        matches!(pick, Pick::Choice(Choice::PullRequest(_))),
                        |row| {
                            row.child(
                                design::icon(Glyph::GitPullRequest)
                                    .size(ui_px(11.0))
                                    .text_color(muted),
                            )
                        },
                    )
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(row.checked, |row| {
                        row.child(design::icon(Glyph::Check).size(ui_px(11.0)))
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.pick_base(pick.clone(), window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .border_t_1()
            .border_color(border)
            .child(header)
            .when_some(bases.error.clone(), |list, error| {
                list.child(
                    div()
                        .id("canvas-worktree-base-error")
                        .role(Role::Label)
                        .aria_label(error.clone())
                        .px_2()
                        .text_color(danger)
                        .child(error),
                )
            })
            .when(waiting, |list| {
                list.child(
                    div()
                        .flex()
                        .justify_center()
                        .py_4()
                        .child(Spinner::new().small()),
                )
            })
            .when(empty, |list| {
                list.child(
                    div()
                        .py_2()
                        .text_center()
                        .text_color(muted)
                        .child("No matches"),
                )
            })
            .child(
                div()
                    .id("canvas-worktree-base-list")
                    .role(Role::ListBox)
                    .aria_label("Base branch or pull request")
                    .max_h(ui_px(220.0))
                    .overflow_y_scroll()
                    .track_scroll(&form.scroll)
                    .children(rows),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::repository_rpc::{Branch, BranchInventory};

    fn name(name: &str) -> FilePath {
        FilePath::Utf8(name.into())
    }

    fn pull(number: u32, title: &str, fork: bool) -> OpenPullRequest {
        OpenPullRequest {
            number,
            title: title.into(),
            branch: format!("head-{number}"),
            author: "ada".into(),
            fork,
        }
    }

    fn bases() -> WorktreeBases {
        let branch = |full: &str| Branch {
            name: name(full),
            commit: "1".repeat(40),
            remote: full.starts_with("refs/remotes/"),
        };
        WorktreeBases {
            branches: BranchInventory {
                repository_present: true,
                current: Some(name("refs/heads/main")),
                head: Some("1".repeat(40)),
                branches: vec![
                    branch("refs/heads/topic"),
                    branch("refs/heads/main"),
                    branch("refs/remotes/origin/main"),
                    branch("refs/remotes/origin/topic"),
                ],
            },
            default: None,
            pull_requests: vec![pull(7, "Fix it", true), pull(8, "Add topic", false)],
        }
    }

    fn labels(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| row.label.as_str()).collect()
    }

    fn checked(rows: &[Row]) -> Vec<&str> {
        let checked = rows.iter().filter(|row| row.checked);
        checked.map(|row| row.label.as_str()).collect()
    }

    /// Legacy `CreateWorktreeForm.test.tsx`.
    #[test]
    fn remote_branches_wait_behind_a_row_until_shown_or_searched() {
        let rows = picker_rows(&bases(), "", false, None);
        assert_eq!(
            labels(&rows),
            [
                "Local",
                "topic",
                "main",
                "Remote",
                "Show 2 remote branches",
                "Pull requests",
                "#7 Fix it · ada",
                "#8 Add topic",
            ]
        );
        assert_eq!(checked(&rows), ["main"]);
        let from_origin = WorktreeBases {
            default: Some(name("refs/remotes/origin/main")),
            ..bases()
        };
        let rows = picker_rows(&from_origin, "", true, None);
        assert_eq!(checked(&rows), ["remotes/origin/main"]);
        let shown = picker_rows(&bases(), "", true, None);
        assert!(labels(&shown).contains(&"remotes/origin/main"));
        assert_eq!(
            labels(&picker_rows(&bases(), "TOPIC", false, None)),
            [
                "Local",
                "topic",
                "Remote",
                "remotes/origin/topic",
                "Pull requests",
                "#8 Add topic",
            ]
        );
        // The author and the branch of a pull request are searched too.
        assert_eq!(
            labels(&picker_rows(&bases(), "head-7", false, None)),
            ["Pull requests", "#7 Fix it · ada"]
        );
        assert!(picker_rows(&bases(), "nothing", false, None).is_empty());
    }

    #[test]
    fn a_pick_decides_what_start_asks_for() {
        let branch = Choice::Branch(name("refs/remotes/origin/main"));
        let review = Choice::PullRequest(pull(7, "Fix it", true));
        assert_eq!(
            checked(&picker_rows(&bases(), "", true, Some(&branch))),
            ["remotes/origin/main"]
        );
        assert_eq!(
            checked(&picker_rows(&bases(), "", true, Some(&review))),
            ["#7 Fix it · ada"]
        );
        let asked = |name: &str, from| {
            Some(StartWorktreeRequest {
                name: name.into(),
                from,
            })
        };
        assert_eq!(
            request(" fix it ", None),
            asked("fix it", WorktreeBase::Default)
        );
        assert_eq!(
            request("fix", Some(&branch)),
            asked(
                "fix",
                WorktreeBase::Branch(name("refs/remotes/origin/main"))
            )
        );
        assert_eq!(request("  ", None), None);
        assert_eq!(request("", Some(&branch)), None);
        // A pull request needs no name.
        assert_eq!(
            request("", Some(&review)),
            asked("head-7", WorktreeBase::PullRequest(7))
        );
    }
}
