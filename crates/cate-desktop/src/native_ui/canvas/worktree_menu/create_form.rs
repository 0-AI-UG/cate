//! The menu's "New worktree…" (Electron `CreateWorktreeForm`): one field over
//! one list. The list has the pull requests, local and remote branches; a pick
//! opens one as it is, or goes to the worktree it has. What is typed narrows
//! the list and names a new branch from the base (the first row, and Enter); a
//! name that is a branch already offers that branch instead. Started from a
//! row's menu, it only names a branch from that one. The worktree lifecycle
//! session does the work.

use super::{super::WorkspaceCanvas, RowKey, row_menu::base_name};
use crate::native_ui::{
    agent_threads::matches_search,
    design::{ActiveCateTheme, Glyph, MenuList, MenuRow, Picked, RowIcon, ui_px},
    worktree_lifecycle::{WorktreeBusy, WorktreeIntent},
};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        OpenPullRequest, StartWorktreeRequest, WorktreeBase, WorktreeBases, branch_name,
    },
};
use gpui_kit::{
    AnyElement, Context, Entity, Focusable, KeyDownEvent, Pixels, Role, SharedString, Subscription,
    Window, canvas,
    component::{
        Sizable,
        input::{InputEvent, InputState},
        spinner::Spinner,
    },
    div,
    prelude::*,
};
use std::{cell::Cell, rc::Rc};

/// The rows that scroll, with the field over and "Back" under them.
const HEIGHT: f32 = 304.0;

/// The open form.
pub(super) struct CreateForm {
    name: Entity<InputState>,
    list: Entity<MenuList>,
    /// The local branch a row's menu started it from.
    from: Option<String>,
    /// As tall as its longest list so far: the menu grows up from the toolbar,
    /// so a list that shrank would move the field while typing in it.
    tallest: Rc<Cell<Pixels>>,
    _typed: Subscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    PullRequest,
    Local,
    Remote,
}

/// A branch or pull request that is there already.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Existing {
    id: String,
    kind: Kind,
    label: String,
    /// Its local branch; none for the pull request of a fork.
    branch: Option<String>,
    search: Vec<String>,
    /// The pull request of a branch.
    note: Option<String>,
    /// The worktree it is open in.
    place: Option<RowKey>,
    request: StartWorktreeRequest,
}

/// A checkout, for the branches and pull requests that have one.
struct Place {
    key: RowKey,
    branch: Option<String>,
    pull_request: Option<u32>,
}

/// The local name of a full branch name.
fn local_name(short: &str, remote: bool) -> &str {
    if remote {
        short.split_once('/').map_or(short, |(_, name)| name)
    } else {
        short
    }
}

fn existing(
    bases: Option<&WorktreeBases>,
    pulls: &[OpenPullRequest],
    places: &[Place],
) -> Vec<Existing> {
    let branches = || bases.iter().flat_map(|bases| &bases.branches.branches);
    let locals: Vec<_> = branches()
        .filter(|branch| !branch.remote)
        .filter_map(|branch| base_name(&branch.name))
        .collect();
    let on = |name: &str| {
        places
            .iter()
            .find(|place| place.branch.as_deref() == Some(name))
    };
    let mut found: Vec<_> = pulls
        .iter()
        .map(|pull| {
            let label = format!("#{} {}", pull.number, pull.title);
            let branch = (!pull.fork).then(|| pull.branch.clone());
            let made = places
                .iter()
                .find(|place| place.pull_request == Some(pull.number));
            Existing {
                id: format!("pr:{}", pull.number),
                kind: Kind::PullRequest,
                search: vec![label.clone(), pull.branch.clone(), pull.author.clone()],
                label,
                note: None,
                place: made
                    .or_else(|| on(branch.as_deref()?))
                    .map(|place| place.key.clone()),
                branch,
                request: StartWorktreeRequest {
                    name: pull.branch.clone(),
                    from: WorktreeBase::PullRequest(pull.number),
                },
            }
        })
        .collect();
    found.extend(branches().filter_map(|branch| {
        let short = base_name(&branch.name)?;
        let name = local_name(short, branch.remote);
        // A remote branch with a local one of the same name is that branch.
        if branch.remote && locals.contains(&name) {
            return None;
        }
        let pull = pulls
            .iter()
            .find(|pull| !pull.fork && pull.branch == name)
            .map(|pull| format!("#{}", pull.number));
        Some(Existing {
            id: format!("branch:{short}"),
            kind: if branch.remote {
                Kind::Remote
            } else {
                Kind::Local
            },
            label: short.to_owned(),
            branch: Some(name.to_owned()),
            search: vec![short.to_owned()],
            note: pull,
            place: on(name).map(|place| place.key.clone()),
            request: StartWorktreeRequest {
                name: name.to_owned(),
                from: WorktreeBase::Existing(branch.name.clone()),
            },
        })
    }));
    found
}

/// What the list shows for a typed text.
#[derive(Debug, Default, PartialEq, Eq)]
struct Offer {
    /// The one the text names.
    exact: Option<Existing>,
    /// The branch it would make.
    create: Option<String>,
    others: Vec<Existing>,
}

impl Offer {
    /// `naming` only offers a new branch.
    fn of(mut found: Vec<Existing>, text: &str, naming: bool) -> Self {
        let query = text.trim();
        // `#7` names a pull request, never a branch.
        let number = query
            .strip_prefix('#')
            .filter(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()));
        let branch = match number {
            Some(_) => String::new(),
            None => branch_name(text),
        };
        // A branch before its pull request.
        let place = match number {
            Some(number) => {
                let id = format!("pr:{number}");
                found.iter().position(|one| one.id == id)
            }
            None if branch.is_empty() => None,
            None => {
                let named = |one: &Existing| one.branch.as_deref() == Some(branch.as_str());
                found
                    .iter()
                    .position(|one| one.kind != Kind::PullRequest && named(one))
                    .or_else(|| found.iter().position(named))
            }
        };
        let exact = place.map(|index| found.remove(index));
        let finds = |query: &str, one: &Existing| {
            let texts: Vec<_> = one.search.iter().map(String::as_str).collect();
            matches_search(query, &texts)
        };
        found.retain(|one| {
            !naming
                && if query.is_empty() {
                    one.place.is_none()
                } else {
                    finds(query, one) || !branch.is_empty() && finds(&branch, one)
                }
        });
        Self {
            create: (exact.is_none() && !branch.is_empty()).then_some(branch),
            exact,
            others: found,
        }
    }
}

impl WorkspaceCanvas {
    /// Opens the form; with `from` it names a branch from that local one.
    pub(super) fn begin_worktree_create(
        &mut self,
        from: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editable_epoch().is_none() || self.dock_state.worktree_menu.lifecycle.discarding {
            return;
        }
        let hint = from.as_ref().map_or_else(
            || "New branch, or search".to_owned(),
            |from| format!("Name a branch from {from}"),
        );
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let typed = cx.subscribe_in(&name, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let list = cx.new(|cx| {
            MenuList::embedded(
                "canvas-worktree-create-list",
                "New worktree",
                Vec::new(),
                window,
                cx,
            )
            .up_to(HEIGHT)
        });
        let naming = from.is_some();
        self.send_worktree_intent(WorktreeIntent::DismissError);
        if !naming {
            self.send_worktree_intent(WorktreeIntent::LoadBases);
        }
        self.report_terminal_focus(false);
        self.terminal_focus = None;
        self.dock_state.worktree_menu.create = Some(CreateForm {
            name: name.clone(),
            list: list.clone(),
            from,
            tallest: Rc::default(),
            _typed: typed,
        });
        self.refill_worktree_create(window, cx);
        // The digits pick from the start, and typing goes to the field.
        if naming {
            name.update(cx, |name, cx| name.focus(window, cx));
        } else {
            list.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn close_worktree_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock_state.worktree_menu.create = None;
        self.send_worktree_intent(WorktreeIntent::DismissError);
        self.focus_worktree_menu(window, cx);
        cx.notify();
    }

    fn create_offer(&self, form: &CreateForm, cx: &Context<Self>) -> Offer {
        let text = form.name.read(cx).value();
        if form.from.is_some() {
            return Offer::of(Vec::new(), &text, true);
        }
        let bases = &self.dock_state.worktree_menu.lifecycle.bases;
        let places: Vec<_> = self
            .shown_worktrees()
            .all
            .into_iter()
            .map(|row| Place {
                pull_request: row
                    .record
                    .as_ref()
                    .and_then(|id| self.document.worktrees.get(id)?.pr_number),
                key: row.key,
                branch: row.branch,
            })
            .collect();
        let found = existing(bases.list.as_deref(), &bases.pull_requests, &places);
        Offer::of(found, &text, false)
    }

    /// Until the branches are known, a typed name may be one of them.
    fn can_name_branch(&self, form: &CreateForm) -> bool {
        let bases = &self.dock_state.worktree_menu.lifecycle.bases;
        self.worktrees_idle() && (form.from.is_some() || bases.list.is_some() || !bases.loading)
    }

    /// What a new branch starts from, as a person knows it.
    fn create_base(&self, form: &CreateForm) -> Option<String> {
        if let Some(from) = &form.from {
            return Some(from.clone());
        }
        let lifecycle = &self.dock_state.worktree_menu.lifecycle;
        let mut summaries = lifecycle.reports.summaries.values();
        let list = lifecycle.bases.list.as_ref();
        let base = list
            .and_then(|list| list.default.as_ref())
            .or_else(|| Some(&summaries.find_map(|summary| summary.base.as_ref())?.name))
            .or_else(|| list?.branches.current.as_ref());
        base.and_then(base_name).map(str::to_owned)
    }

    fn create_branch(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.dock_state.worktree_menu.create.as_ref() else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_owned();
        if branch_name(&name).is_empty() || !self.can_name_branch(form) {
            return;
        }
        let from = form.from.as_ref().map_or(WorktreeBase::Default, |from| {
            WorktreeBase::Branch(FilePath::Utf8(format!("refs/heads/{from}")))
        });
        self.send_worktree_intent(WorktreeIntent::Create(StartWorktreeRequest { name, from }));
        cx.notify();
    }

    fn open_existing(&mut self, one: &Existing, window: &mut Window, cx: &mut Context<Self>) {
        if !self.worktrees_idle() {
            return;
        }
        match &one.place {
            None => self.send_worktree_intent(WorktreeIntent::Create(one.request.clone())),
            Some(key) => {
                self.dock_state.worktree_menu.open(Some(key.clone()));
                self.focus_checkout(Some(key.clone()));
                self.close_worktree_create(window, cx);
            }
        }
        cx.notify();
    }

    /// Enter after a name is the first row, wherever the pointer rests.
    /// Escape goes back to the worktrees; the next one closes the menu.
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
            "escape" => self.close_worktree_create(window, cx),
            "enter" if form.name.focus_handle(cx).is_focused(window) => {
                let offer = self.create_offer(form, cx);
                match (offer.exact, offer.create) {
                    (Some(exact), _) => self.open_existing(&exact, window, cx),
                    (None, Some(_)) => self.create_branch(cx),
                    _ => return,
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The list follows the text and what is known of the branches.
    pub(in crate::native_ui::canvas) fn refill_worktree_create(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = &self.dock_state.worktree_menu.create {
            let rows = self.create_rows(form, cx);
            let list = form.list.clone();
            list.update(cx, |list, cx| list.replace(rows, window, cx));
        }
    }

    fn create_rows(&self, form: &CreateForm, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let lifecycle = &self.dock_state.worktree_menu.lifecycle;
        let idle = self.worktrees_idle();
        let offer = self.create_offer(form, cx);
        let query = !form.name.read(cx).value().trim().is_empty();
        let row = |one: Existing| {
            let glyph = match one.kind {
                Kind::PullRequest => Glyph::GitPullRequest,
                _ => Glyph::GitBranch,
            };
            let hint = match &one.place {
                Some(_) => Some("open here".to_owned()),
                None => one.note.clone(),
            };
            let row = MenuRow::new(
                one.id.clone(),
                one.label.clone(),
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.open_existing(&one, window, cx);
                }),
            );
            let row = row.icon(RowIcon::Glyph(glyph)).enabled(idle);
            match hint {
                Some(hint) => row.hint(hint),
                None => row,
            }
        };
        let label = form.from.as_ref().map_or_else(
            || "Name a new branch, or find a branch or pull request".to_owned(),
            |from| format!("Name a branch from {from}"),
        );
        let mut rows = vec![MenuRow::field(label, &form.name)];
        if lifecycle.busy == Some(WorktreeBusy::Creating) {
            rows.push(waiting("creating", "Creating worktree"));
        }
        if let Some(error) = &lifecycle.error {
            rows.push(message("create-error", error, true));
        }
        let before = rows.len();
        if let Some(exact) = offer.exact {
            rows.push(MenuRow::note(match exact.kind {
                Kind::PullRequest => "Pull request",
                _ => "Existing branch",
            }));
            rows.push(row(exact));
        } else if let Some(branch) = offer.create {
            rows.push(MenuRow::note(self.create_base(form).map_or_else(
                || "New branch".to_owned(),
                |base| format!("New branch from {base}"),
            )));
            rows.push(
                MenuRow::new(
                    "create",
                    branch.clone(),
                    cx.listener(|view, _: &Picked, _, cx| view.create_branch(cx)),
                )
                .name(format!("Create {branch}"))
                .icon(RowIcon::Glyph(Glyph::Plus))
                .enabled(self.can_name_branch(form)),
            );
        }
        let mut others = offer.others;
        for (title, kind) in [
            ("Pull requests", Kind::PullRequest),
            ("Local branches", Kind::Local),
            ("Remote branches", Kind::Remote),
        ] {
            let (these, rest): (Vec<_>, _) = others.into_iter().partition(|one| one.kind == kind);
            others = rest;
            if these.is_empty() {
                continue;
            }
            // A search has its groups open, whichever are closed without one.
            let id = if query {
                format!("found {title}")
            } else {
                title.to_owned()
            };
            let count = these.len().to_string();
            let these = these.into_iter().map(&row).collect();
            rows.push(MenuRow::group(id, title, true, these).hint(count));
        }
        if form.from.is_none() {
            if lifecycle.bases.loading {
                rows.push(waiting("loading", "Loading branches and pull requests"));
            }
            if let Some(error) = &lifecycle.bases.error {
                rows.push(message("load-error", error, false));
            }
        }
        if rows.len() == before {
            let empty = match form.from {
                Some(_) => "Type a name for the new branch",
                None => "No branches or pull requests without a worktree",
            };
            rows.push(message("empty", empty, false));
        }
        let back = MenuRow::new(
            "back",
            "Back",
            cx.listener(|view, _: &Picked, window, cx| view.close_worktree_create(window, cx)),
        );
        let back = back.icon(RowIcon::Glyph(Glyph::ArrowLeft)).chord("escape");
        vec![rows, vec![back.stays()]]
    }

    pub(super) fn render_worktree_create(
        &self,
        height: Pixels,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let form = self.dock_state.worktree_menu.create.as_ref()?;
        let tallest = Rc::clone(&form.tallest);
        Some(
            div()
                .id("canvas-worktree-create-form")
                .role(Role::Group)
                .aria_label("New worktree")
                .relative()
                .flex()
                .flex_col()
                .max_h(height)
                .min_h(form.tallest.get().min(height))
                .capture_key_down(cx.listener(Self::create_form_key))
                .child(form.list.clone())
                .child(
                    canvas(
                        move |area, _, _| tallest.set(tallest.get().max(area.size.height)),
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .into_any_element(),
        )
    }
}

fn waiting(id: &'static str, label: &'static str) -> MenuRow {
    MenuRow::control(id, move |_, _| {
        div()
            .id(format!("{id}-spinner"))
            .role(Role::Label)
            .aria_label(label)
            .py_1()
            .flex()
            .justify_center()
            .child(Spinner::new().small())
            .into_any_element()
    })
}

fn message(id: &'static str, text: &str, failed: bool) -> MenuRow {
    let text = SharedString::from(text.to_owned());
    MenuRow::control(id, move |_, cx| {
        let theme = &cx.cate().app;
        div()
            .id(format!("{id}-text"))
            .role(Role::Label)
            .aria_label(text.clone())
            .text_size(ui_px(11.0))
            .text_color(if failed {
                theme.git_deleted
            } else {
                theme.text_muted
            })
            .child(text.clone())
            .into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::WorktreeId;
    use cate_protocol::repository_rpc::{Branch, BranchInventory};

    fn pull(number: u32, title: &str, branch: &str, fork: bool) -> OpenPullRequest {
        OpenPullRequest {
            number,
            title: title.into(),
            branch: branch.into(),
            author: "ada".into(),
            fork,
        }
    }

    fn found() -> Vec<Existing> {
        let branch = |full: &str| Branch {
            name: FilePath::Utf8(full.into()),
            commit: "1".repeat(40),
            remote: full.starts_with("refs/remotes/"),
        };
        let bases = WorktreeBases {
            branches: BranchInventory {
                repository_present: true,
                current: Some(FilePath::Utf8("refs/heads/main".into())),
                head: Some("1".repeat(40)),
                branches: vec![
                    branch("refs/heads/topic"),
                    branch("refs/heads/main"),
                    branch("refs/remotes/origin/main"),
                    branch("refs/remotes/origin/feat/x"),
                ],
            },
            default: None,
        };
        let pulls = [
            pull(7, "Fix it", "patch-1", true),
            pull(8, "Add x", "feat/x", false),
            pull(9, "Review me", "review", false),
        ];
        let place = |key: Option<&str>, branch: &str, pull_request| Place {
            key: key.map(|id| WorktreeId::new(id).unwrap()),
            branch: Some(branch.into()),
            pull_request,
        };
        let places = [
            place(None, "main", None),
            place(Some("review"), "pr-9", Some(9)),
        ];
        existing(Some(&bases), &pulls, &places)
    }

    fn labels(offer: &Offer) -> Vec<&str> {
        offer.others.iter().map(|one| one.label.as_str()).collect()
    }

    /// Electron `CreateWorktreeForm.test.tsx`.
    #[test]
    fn the_list_offers_what_has_no_worktree_until_something_is_typed() {
        let offer = Offer::of(found(), " ", false);
        assert_eq!(
            labels(&offer),
            ["#7 Fix it", "#8 Add x", "topic", "origin/feat/x"]
        );
        assert_eq!((offer.exact, offer.create), (None, None));
        let feat = &offer.others[3];
        assert_eq!(feat.note.as_deref(), Some("#8"));
        let from = FilePath::Utf8("refs/remotes/origin/feat/x".into());
        assert_eq!(feat.request.from, WorktreeBase::Existing(from));

        // A search finds those with a worktree too, by branch and author.
        let search = |text| Offer::of(found(), text, false);
        assert_eq!(labels(&search("rev")), ["#9 Review me"]);
        assert_eq!(
            search("rev").others[0].place,
            Some(Some(WorktreeId::new("review").unwrap()))
        );
        assert_eq!(labels(&search("ADA")).len(), 3);
        assert_eq!(labels(&search("patch-1")), ["#7 Fix it"]);
        assert!(labels(&search("nothing")).is_empty());
    }

    #[test]
    fn a_typed_name_is_a_new_branch_unless_it_is_there() {
        let named = |text| Offer::of(found(), text, false);
        let new = named("fix the login bug");
        assert_eq!(new.create.as_deref(), Some("fix-the-login-bug"));
        assert_eq!(new.exact, None);

        let topic = named("topic");
        assert_eq!(topic.create, None);
        assert_eq!(topic.exact.unwrap().id, "branch:topic");
        // The branch, not its pull request.
        assert_eq!(named("feat/x").exact.unwrap().id, "branch:origin/feat/x");
        let main = named("main").exact.unwrap();
        assert_eq!(main.place, Some(None));
        // The branch of a fork is no branch here.
        assert_eq!(named("patch-1").create.as_deref(), Some("patch-1"));

        let seven = named("#7");
        assert_eq!(seven.exact.unwrap().id, "pr:7");
        let unknown = named("#70");
        assert_eq!((unknown.exact, unknown.create), (None, None));
    }

    #[test]
    fn started_from_a_branch_it_only_names_a_new_one() {
        let offer = Offer::of(Vec::new(), "next step", true);
        assert_eq!(offer.create.as_deref(), Some("next-step"));
        assert!(offer.others.is_empty());
        assert_eq!(Offer::of(found(), "rev", true).others, []);
    }
}
