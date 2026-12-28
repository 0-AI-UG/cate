//! "Add skill" in the skills menu (Electron `AddSkillList` and
//! `AddRepository`): one field over the catalog, by repository. Picking a skill
//! adds it to the workspace; dragging it onto the canvas also puts it there.
//! The catalog's repositories are managed here too.

use super::{
    skill_drag::PickedSkill,
    skills_menu::{HEIGHT, SkillsMenu, loading},
};
use crate::native_ui::{
    design::{
        Glyph, MenuButton, MenuList, MenuRow, Picked, RowIcon, Tip, icon_button, in_field, ui_px,
    },
    skills::{LookUp, SkillsIntent, SkillsScreen, to_add},
};
use cate_model::skills::{
    SkillEntry, SkillRepo, SkillState,
    catalog::{SkillFilter, SkillOrder, by_repo, search, search_terms},
    source_url, text_order,
};
use gpui_kit::{
    AppContext, Bounds, Context, Div, Entity, Focusable, KeyDownEvent, Pixels, PromptLevel,
    Subscription, Window, canvas,
    component::{
        Selectable, Sizable,
        input::{InputEvent, InputState},
    },
    div,
    prelude::*,
    px,
};
use std::{
    cell::Cell,
    collections::BTreeSet,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Rows drawn of a search in a catalog of a thousand; typing finds the others.
const SHOWN: usize = 50;

const ORDERS: [(SkillOrder, &str, &str); 3] = [
    (SkillOrder::Stars, "stars", "Most Stars"),
    (SkillOrder::Updated, "updated", "Recently Updated"),
    (SkillOrder::Name, "name", "Name"),
];

/// A list under its field.
struct Finder {
    list: Entity<MenuList>,
    field: Entity<InputState>,
    _changes: Subscription,
}

pub(super) struct Adding {
    skills: Finder,
    filter: SkillFilter,
    repository: Option<AddRepository>,
    /// As high as its longest list so far: the menu grows up from the toolbar,
    /// so a list that shrank would move the field while typing in it.
    drawn: Rc<Cell<Bounds<Pixels>>>,
}

struct AddRepository {
    finder: Finder,
    /// Why what was typed is no repository.
    wrong: bool,
    /// What was typed was looked up; until then no answer is about it.
    looked: bool,
    /// The catalog is being changed, which closes this once it is.
    changing: bool,
}

/// What a row of a skill the workspace has says of it.
fn added(state: &SkillState) -> (&'static str, bool) {
    match state {
        SkillState::Installed => ("Added", false),
        SkillState::Installing => ("Adding\u{2026}", false),
        SkillState::Failed(_) => ("Failed", true),
        SkillState::Missing => ("Not installed", false),
    }
}

/// Counts as people read them: 1,234.
fn thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// A repository of the catalog with those of its skills that are drawn.
struct Shelf<'a> {
    repo: &'a str,
    count: usize,
    entries: &'a [&'a SkillEntry],
}

/// The first `room` skills over all repositories, and how many are left.
fn shelves<'a>(
    groups: &'a [(&'a str, Vec<&'a SkillEntry>)],
    mut room: usize,
) -> (Vec<Shelf<'a>>, usize) {
    let mut left = 0;
    let mut shelves = Vec::new();
    for (repo, entries) in groups {
        let drawn = entries.len().min(room);
        left += entries.len() - drawn;
        if room > 0 {
            shelves.push(Shelf {
                repo,
                count: entries.len(),
                entries: &entries[..drawn],
            });
        }
        room -= drawn;
    }
    (shelves, left)
}

fn finder(
    id: &'static str,
    label: &'static str,
    placeholder: &'static str,
    changed: impl Fn(&mut SkillsMenu, &mut Window, &mut Context<SkillsMenu>) + 'static,
    window: &mut Window,
    cx: &mut Context<SkillsMenu>,
) -> Finder {
    let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    let changes = cx.subscribe_in(&field, window, move |menu, _, event, window, cx| {
        if matches!(event, InputEvent::Change) {
            changed(menu, window, cx);
        }
    });
    Finder {
        list: cx.new(|cx| MenuList::embedded(id, label, vec![Vec::new()], window, cx)),
        field,
        _changes: changes,
    }
}

fn back(cx: &Context<SkillsMenu>) -> MenuRow {
    let back = |menu: &mut SkillsMenu, _: &Picked, window: &mut Window, cx: &mut Context<_>| {
        menu.go_back(window, cx);
    };
    MenuRow::new("back", "Back", cx.listener(back))
        .icon(RowIcon::Glyph(Glyph::ArrowLeft))
        .chord("escape")
        .stays()
}

impl Adding {
    pub(super) fn list(&self) -> &Entity<MenuList> {
        let repository = self.repository.as_ref();
        repository.map_or(&self.skills.list, |repository| &repository.finder.list)
    }

    pub(super) fn draw(&self) -> Div {
        let drawn = Rc::clone(&self.drawn);
        div()
            .relative()
            .min_h(self.drawn.get().size.height.max(px(1.0)))
            .max_h(ui_px(HEIGHT))
            .flex()
            .flex_col()
            .child(self.list().clone())
            .child(
                canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
    }
}

impl SkillsMenu {
    pub(super) fn begin_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.adding = Some(Adding {
            skills: finder(
                "add-skill",
                "Add skill",
                "Search skills",
                |menu, window, cx| menu.show_adding(window, cx),
                window,
                cx,
            ),
            filter: SkillFilter::default(),
            repository: None,
            drawn: Rc::default(),
        });
        self.ask(SkillsIntent::Catalog { fresh: false });
        self.show(window, cx);
        self.take_keys(window, cx);
    }

    fn take_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle(cx).focus(window, cx);
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(adding) = &mut self.adding else {
            return;
        };
        if adding.repository.take().is_none() {
            self.adding = None;
        }
        self.show(window, cx);
        self.take_keys(window, cx);
    }

    /// Whether the key did something here.
    pub(super) fn key_while_adding(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(adding) = &self.adding else {
            return false;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.go_back(window, cx),
            // Until it is looked into, Enter looks, whichever row is active;
            // then it picks the row.
            "enter" if in_field(window) => {
                let Some(repository) = &adding.repository else {
                    return false;
                };
                let typed = repository.finder.field.read(cx).value();
                let found = matches!(self.screen.look_up, LookUp::Found { .. });
                if typed.trim().is_empty() || repository.looked && found {
                    return false;
                }
                self.look_up(window, cx);
            }
            _ => return false,
        }
        true
    }

    /// Draws what is known now of the catalog.
    pub(super) fn show_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_repository(window, cx);
        let Some(adding) = &self.adding else {
            return;
        };
        let (list, rows) = match &adding.repository {
            Some(repository) => (
                repository.finder.list.clone(),
                self.repository_rows(repository, cx),
            ),
            None => (adding.skills.list.clone(), self.catalog_rows(adding, cx)),
        };
        list.update(cx, |list, cx| list.replace(rows, window, cx));
        cx.notify();
    }

    fn catalog_rows(&self, adding: &Adding, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let catalog = &self.screen.catalog;
        let index = catalog.index.as_ref();
        let entries = index.map_or(&[][..], |index| index.as_slice());
        let typed = adding.skills.field.read(cx).value();
        let terms = search_terms(&typed);
        let filter = &adding.filter;
        let filtered = filter.repo.is_some() || filter.recent || filter.hide_added;
        let known = self.screen.workspace.as_ref();
        let known = known.map_or(&[][..], |known| known.skills.as_slice());
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_secs());
        let found = search(entries, &terms, filter, known, now);

        let mut field = MenuRow::field("Find a skill", &adding.skills.field)
            .icon(RowIcon::Glyph(Glyph::Search))
            .busy((catalog.loading && index.is_some()).then_some("Working"));
        if index.is_some() {
            field = field.controls(self.filter_button(filter, entries, filtered, cx));
        }
        let mut rows = vec![field];
        if let Some(cause) = &catalog.error {
            rows.push(MenuRow::note(cause.clone()).state("", true));
        }
        if index.is_some() && terms.is_empty() && !filtered {
            rows.extend(self.empty_repositories(entries, cx));
        }
        let groups = by_repo(found);
        // The repositories are closed until one is opened. A search and a lone
        // one start open.
        let narrowed = !terms.is_empty() || groups.len() == 1;
        let room = if terms.is_empty() { usize::MAX } else { SHOWN };
        let (shelves, left) = shelves(&groups, room);
        rows.extend(shelves.iter().map(|shelf| {
            let entries = shelf.entries.iter();
            let entries = entries.map(|entry| self.catalog_row(entry, cx)).collect();
            let place = if narrowed { "found" } else { "repo" };
            let id = format!("{place}:{}", shelf.repo);
            MenuRow::group(id, shelf.repo.to_owned(), narrowed, entries)
                .state(thousands(shelf.count), false)
                .bare()
                .menu(self.repository_menu(shelf.repo, false, cx))
        }));
        if left > 0 {
            let more = format!("{} more, type to find one", thousands(left));
            rows.push(MenuRow::note(more));
        }
        if index.is_none() && catalog.loading {
            rows.push(MenuRow::control("loading", |_, _| {
                loading("Loading the catalog")
            }));
        }
        if index.is_none() && catalog.error.is_some() {
            let again = |menu: &mut Self, _: &Picked, _: &mut Window, _: &mut Context<Self>| {
                menu.ask(SkillsIntent::Catalog { fresh: true });
            };
            rows.push(MenuRow::new("retry", "Try again", cx.listener(again)));
        }
        if index.is_some() && groups.is_empty() {
            rows.push(MenuRow::note("No skills found"));
        }
        let repository = |menu: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<_>| {
            menu.begin_repository(window, cx);
        };
        let repository = cx.listener(repository);
        let repository = MenuRow::new("add-repo", "Add repository\u{2026}", repository)
            .icon(RowIcon::Glyph(Glyph::Plus))
            .stays();
        vec![rows, vec![repository, back(cx)]]
    }

    /// Repositories the catalog has no skill of, on top: most could not be
    /// read.
    fn empty_repositories(&self, entries: &[SkillEntry], cx: &Context<Self>) -> Vec<MenuRow> {
        let listed: BTreeSet<_> = entries
            .iter()
            .map(|entry| entry.skill.source.repo.to_lowercase())
            .collect();
        let sources = self.screen.catalog.sources.added.iter();
        let empty = sources.filter(|source| !listed.contains(&source.repo.repo.to_lowercase()));
        empty
            .map(|source| {
                let failed = source.error.is_some();
                let why = source.error.clone();
                let why = why.unwrap_or_else(|| "No skills here".into());
                let repo = &source.repo.repo;
                let (id, why) = (format!("repo:{repo}"), MenuRow::note(why));
                MenuRow::group(id, repo.clone(), false, vec![why])
                    .state(if failed { "Failed" } else { "0" }, failed)
                    .bare()
                    .menu(self.repository_menu(repo, failed, cx))
            })
            .collect()
    }

    fn catalog_row(&self, entry: &SkillEntry, cx: &Context<Self>) -> MenuRow {
        let skill = entry.skill.clone();
        let known = self.screen.workspace.iter();
        let mut known = known.flat_map(|known| &known.skills);
        let here = known.find(|here| {
            let origin = here.origin.as_ref();
            origin.is_some_and(|origin| origin.id == skill.id)
        });
        let (canvas, dragged) = (self.canvas.clone(), PickedSkill::of_catalog(&skill));
        let add = {
            let skill = skill.clone();
            move |menu: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<Self>| {
                match to_add(&menu.screen, &skill) {
                    Ok(Some(skill)) => menu.ask(SkillsIntent::Install(skill)),
                    Ok(None) => {}
                    Err(taken) => {
                        drop(window.prompt(PromptLevel::Critical, &taken, None, &["OK"], cx));
                    }
                }
            }
        };
        let there = here.is_some();
        let (view, page) = (cx.weak_entity(), source_url(&skill.source));
        let id = format!("skill:{}", skill.id);
        let mut row = MenuRow::new(id, skill.name.clone(), cx.listener(add.clone()))
            .drag(move |event, window, cx| {
                let _ = canvas.update(cx, |canvas, cx| {
                    canvas.begin_skill_drag(dragged.clone(), None, event, window, cx);
                });
            })
            .menu(move |_, _| {
                let (view, add, page) = (view.clone(), add.clone(), page.clone());
                vec![vec![
                    MenuRow::new("add", "Add to Workspace", move |picked, window, cx| {
                        let _ = view.update(cx, |menu, cx| add(menu, picked, window, cx));
                    })
                    .enabled(!there),
                    MenuRow::new("github", "Open on GitHub", move |_, _, cx| {
                        cx.open_url(&page);
                    }),
                ]]
            });
        if let Some(here) = here {
            let (says, wrong) = added(&here.state);
            row = row.state(says, wrong);
        }
        row
    }

    fn repository_menu(
        &self,
        repo: &str,
        failed: bool,
        cx: &Context<Self>,
    ) -> impl Fn(&mut Window, &mut gpui_kit::App) -> Vec<Vec<MenuRow>> + use<> {
        let (view, repo) = (cx.weak_entity(), repo.to_owned());
        move |_, _| {
            let (again, remove) = (view.clone(), view.clone());
            let again = MenuRow::new("again", "Try Again", move |_, _, cx| {
                let _ = again.update(cx, |menu, _| {
                    menu.ask(SkillsIntent::Catalog { fresh: true });
                });
            });
            let page = format!("https://github.com/{repo}");
            let github = MenuRow::new("github", "Open on GitHub", move |_, _, cx| {
                cx.open_url(&page);
            });
            let repo = repo.clone();
            let remove = MenuRow::new("remove", "Remove\u{2026}", move |_, window, cx| {
                let _ = remove.update(cx, |menu, cx| menu.remove_repository(&repo, window, cx));
            });
            let again = failed.then_some(again);
            vec![again.into_iter().chain([github, remove]).collect()]
        }
    }

    fn remove_repository(&mut self, repo: &str, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove {repo} from the catalog?"),
            Some("Skills installed from it stay."),
            &["Remove", "Cancel"],
            cx,
        );
        let repo = repo.to_owned();
        cx.spawn(async move |menu, cx| {
            if answer.await == Ok(0) {
                let _ = menu.update(cx, |menu, _| menu.ask(SkillsIntent::RemoveRepo(repo)));
            }
        })
        .detach();
    }

    /// Orders the catalog and narrows it.
    fn filter_button(
        &self,
        filter: &SkillFilter,
        entries: &[SkillEntry],
        filtered: bool,
        cx: &Context<Self>,
    ) -> impl Fn(&mut Window, &mut gpui_kit::App) -> gpui_kit::AnyElement + 'static + use<> {
        let repos: BTreeSet<_> = entries
            .iter()
            .map(|entry| &entry.skill.source.repo)
            .collect();
        let mut repos: Vec<_> = repos.into_iter().cloned().collect();
        repos.sort_by(|a, b| text_order(a, b));
        let (view, filter, repos) = (cx.weak_entity(), filter.clone(), Rc::new(repos));
        move |_, _| {
            let (view, filter, repos) = (view.clone(), filter.clone(), Rc::clone(&repos));
            let rows = move |_: &mut Window, _: &mut gpui_kit::App| {
                let pick = |id: String, label: &str, on: bool, next: SkillFilter| {
                    let view = view.clone();
                    let row = MenuRow::new(id, label.to_owned(), move |_, window, cx| {
                        let _ = view.update(cx, |menu, cx| {
                            if let Some(adding) = &mut menu.adding {
                                adding.filter = next.clone();
                            }
                            menu.show_adding(window, cx);
                        });
                    });
                    row.checked(on)
                };
                let with = |change: &dyn Fn(&mut SkillFilter)| {
                    let mut next = filter.clone();
                    change(&mut next);
                    next
                };
                let orders = ORDERS.map(|(order, id, label)| {
                    let next = with(&|next| next.order = order);
                    pick(id.into(), label, filter.order == order, next)
                });
                let of = |repo: Option<&String>| {
                    let id = format!("repo:{}", repo.map_or("", String::as_str));
                    let next = with(&|next| next.repo = repo.cloned());
                    let label = repo.map_or("All", String::as_str);
                    pick(id, label, filter.repo.as_ref() == repo, next)
                };
                let all = std::iter::once(of(None)).chain(repos.iter().map(|repo| of(Some(repo))));
                vec![
                    orders.into_iter().collect(),
                    vec![
                        pick(
                            "recent".into(),
                            "Updated in the Last 30 Days",
                            filter.recent,
                            with(&|next| next.recent = !filter.recent),
                        ),
                        pick(
                            "hide-added".into(),
                            "Hide Added",
                            filter.hide_added,
                            with(&|next| next.hide_added = !filter.hide_added),
                        ),
                        MenuRow::submenu("repos", "Repository", vec![all.collect()]),
                    ],
                ]
            };
            let tip = Tip::new("Filter and order").top();
            let button = icon_button("skill-filter", Glyph::ListFilter, tip)
                .xsmall()
                .selected(filtered);
            MenuButton::new(button, "skill-filter-menu", "Filter skills", rows)
                .over()
                .into_any_element()
        }
    }

    fn begin_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changed = |menu: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if let Some(repository) = menu.repository_mut() {
                (repository.wrong, repository.looked) = (false, false);
            }
            menu.show_adding(window, cx);
        };
        let finder = finder(
            "add-repository",
            "Add repository",
            "owner/repo or GitHub address",
            changed,
            window,
            cx,
        );
        self.ask(SkillsIntent::LookUp(None));
        if let Some(adding) = &mut self.adding {
            adding.repository = Some(AddRepository {
                finder,
                wrong: false,
                looked: false,
                changing: false,
            });
        }
        self.show_adding(window, cx);
        self.take_keys(window, cx);
    }

    fn repository_mut(&mut self) -> Option<&mut AddRepository> {
        self.adding.as_mut()?.repository.as_mut()
    }

    fn look_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = self.repository_mut() else {
            return;
        };
        let named = SkillRepo::parse(&repository.finder.field.read(cx).value());
        repository.wrong = named.is_none();
        repository.looked = named.is_some();
        if named.is_some() {
            self.ask(SkillsIntent::LookUp(named));
        }
        self.show_adding(window, cx);
    }

    /// What the look came to: a repository found gives the list the keys, so
    /// that its digits pick it, and a catalog that changed shows itself.
    fn end_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let look_up = self.screen.look_up.clone();
        let Some(repository) = self.repository_mut() else {
            return;
        };
        match look_up {
            LookUp::Found { .. } if repository.looked && in_field(window) => {
                repository.finder.list.focus_handle(cx).focus(window, cx);
            }
            LookUp::Done(repo) if repository.changing => {
                self.ask(SkillsIntent::LookUp(None));
                let Some(adding) = &mut self.adding else {
                    return;
                };
                adding.repository = None;
                if let Some(repo) = repo {
                    adding.skills.list.update(cx, |list, _| {
                        list.open_group(format!("repo:{repo}"));
                    });
                }
                self.take_keys(window, cx);
            }
            LookUp::Failed(_) => repository.changing = false,
            _ => {}
        }
    }

    fn repository_rows(&self, repository: &AddRepository, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let SkillsScreen {
            look_up, catalog, ..
        } = &*self.screen;
        let about = (repository.looked || repository.changing).then_some(look_up);
        let working = matches!(about, Some(LookUp::Working));
        let named = SkillRepo::parse(&repository.finder.field.read(cx).value());
        let mut rows = vec![
            MenuRow::field("Repository", &repository.finder.field)
                .icon(RowIcon::Glyph(Glyph::GitBranch))
                .busy(working.then_some("Working")),
        ];
        let wrong = match about {
            Some(LookUp::Failed(cause)) => Some(cause.clone()),
            _ if repository.wrong => Some("Enter owner/repo or a GitHub address.".into()),
            _ => None,
        };
        let empty = wrong.is_none();
        rows.extend(wrong.map(|wrong| MenuRow::note(wrong).state("", true)));
        let before = rows.len();
        match (about, named) {
            (Some(LookUp::Found { named, repo, fresh }), _) => {
                let (named, many) = (named.clone(), if *fresh == 1 { "" } else { "s" });
                let add = move |menu: &mut Self, _: &Picked, _: &mut Window, _: &mut Context<_>| {
                    menu.change_catalog(SkillsIntent::AddRepo(named.clone()));
                };
                rows.push(
                    MenuRow::new("add", format!("Add {repo}"), cx.listener(add))
                        .icon(RowIcon::Glyph(Glyph::Plus))
                        .state(format!("{fresh} skill{many}"), false),
                );
            }
            (_, Some(named)) => {
                let look =
                    |menu: &mut Self, _: &Picked, window: &mut Window, cx: &mut Context<_>| {
                        menu.look_up(window, cx);
                    };
                let label = format!("Look up {}", named.repo);
                rows.push(
                    MenuRow::new("look", label, cx.listener(look))
                        .icon(RowIcon::Glyph(Glyph::Search))
                        .enabled(!working),
                );
            }
            _ => {}
        }
        let removed = catalog.sources.removed.len();
        if removed > 0 {
            let restore = |menu: &mut Self, _: &Picked, _: &mut Window, _: &mut Context<_>| {
                menu.change_catalog(SkillsIntent::RestoreRepos);
            };
            let label = format!("Restore {removed} removed");
            rows.push(
                MenuRow::new("restore", label, cx.listener(restore))
                    .icon(RowIcon::Glyph(Glyph::Undo2))
                    .enabled(!working),
            );
        }
        if rows.len() == before && empty {
            rows.push(MenuRow::note("Type or paste a repository"));
        }
        vec![rows, vec![back(cx)]]
    }

    fn change_catalog(&mut self, intent: SkillsIntent) {
        if let Some(repository) = self.repository_mut() {
            repository.changing = true;
        }
        self.ask(intent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::skills::{SkillSourceRef, SkillToInstall};

    fn entry(repo: &str, name: &str) -> SkillEntry {
        SkillEntry {
            skill: SkillToInstall {
                id: format!("{repo}/{name}"),
                name: name.into(),
                description: String::new(),
                source: SkillSourceRef {
                    repo: repo.into(),
                    reference: "main".into(),
                    path: name.into(),
                },
            },
            stars: None,
            updated_at: None,
            first_party: false,
        }
    }

    #[test]
    fn a_search_draws_its_first_rows_over_all_repositories() {
        let index: Vec<_> = [("a/a", 30), ("b/b", 30), ("c/c", 5)]
            .into_iter()
            .flat_map(|(repo, count)| (0..count).map(move |at| entry(repo, &at.to_string())))
            .collect();
        let groups = by_repo(&index);
        let drawn = |room| {
            let (shelves, left) = shelves(&groups, room);
            let shelves = shelves.iter();
            let shelves: Vec<_> = shelves
                .map(|shelf| (shelf.repo, shelf.count, shelf.entries.len()))
                .collect();
            (shelves, left)
        };
        assert_eq!(drawn(SHOWN), (vec![("a/a", 30, 30), ("b/b", 30, 20)], 15));
        assert_eq!(drawn(usize::MAX).1, 0);
        assert_eq!(drawn(usize::MAX).0.len(), 3);
    }

    #[test]
    fn counts_read_with_commas() {
        let read = [5, 999, 1000, 1_234_567].map(thousands);
        assert_eq!(read, ["5", "999", "1,000", "1,234,567"]);
    }
}
