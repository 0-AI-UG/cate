use super::{super::tools::SpawnKind, *};
use crate::native_ui::canvas::Losses;
use cate_protocol::repository_rpc::CheckoutPlace;

fn worktree(path: &str, color: &str, label: Option<&str>) -> Worktree {
    Worktree {
        path: path.into(),
        color: color.into(),
        label: label.map(Into::into),
        pr_number: None,
        status: WorktreeStatus::Ready,
    }
}

fn fixture() -> (Document, WorktreeId, WorktreeId) {
    let mut document = Document::default();
    let feature = WorktreeId::new("feature").unwrap();
    let hotfix = WorktreeId::new("hotfix").unwrap();
    document.worktrees.insert(
        feature.clone(),
        worktree("/work/feature", "cyan", Some("Feature A")),
    );
    document
        .worktrees
        .insert(hotfix.clone(), worktree("/work/hotfix", "magenta", None));
    (document, feature, hotfix)
}

#[test]
fn rows_list_the_primary_first_with_where_their_checkouts_are() {
    let (document, feature, hotfix) = fixture();
    let place = |path: &str, branch: &str| CheckoutPlace {
        path: path.into(),
        branch: Some(branch.into()),
    };
    let git = Checkouts {
        primary: Some(place("/work/repo", "main")),
        linked: vec![place("/work/feature", "feat/a")],
        ..Checkouts::default()
    };
    let rows = menu_rows(&document, Some("/work/repo"), &git);
    let told: Vec<_> = rows
        .iter()
        .map(|row| {
            let branch = row.branch.as_deref();
            (
                row.key.clone(),
                row.label.as_str(),
                row.color.as_str(),
                row.path.as_str(),
                branch,
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            (
                None,
                "main",
                PRIMARY_WORKTREE_COLOR,
                "/work/repo",
                Some("main")
            ),
            (
                Some(feature.clone()),
                "Feature A",
                "cyan",
                "/work/feature",
                Some("feat/a")
            ),
            (Some(hotfix), "hotfix", "magenta", "/work/hotfix", None),
        ]
    );
    assert!(rows[0].primary && rows[0].record.is_none());
    assert_eq!(rows[1].record, Some(feature));
    assert_eq!(
        launch::launch_label(&rows[1], SpawnKind::Terminal),
        "New Terminal in Feature A"
    );
}

/// Electron keeps the row, marked busy, and offers the checkout nowhere.
#[test]
fn a_worktree_being_removed_keeps_its_row_and_is_offered_nowhere() {
    let (mut document, feature, hotfix) = fixture();
    document.worktrees.get_mut(&feature).unwrap().status = WorktreeStatus::Removing;
    let root = Some("/work/repo");
    let rows: Vec<_> = menu_rows(&document, root, &Checkouts::default())
        .into_iter()
        .map(|row| (row.key, row.removing))
        .collect();
    assert_eq!(
        rows,
        [
            (None, false),
            (Some(hotfix.clone()), false),
            (Some(feature), true)
        ]
    );
    let offered: Vec<_> =
        super::super::worktree_tint::worktree_choices(&document, root, &Checkouts::default())
            .into_iter()
            .map(|(key, _)| key)
            .collect();
    assert_eq!(offered, [None, Some(hotfix)]);
}

#[test]
fn a_primary_with_a_record_can_be_renamed_and_recolored() {
    let (mut document, _, _) = fixture();
    let main = WorktreeId::new("main").unwrap();
    document
        .worktrees
        .insert(main.clone(), worktree("/work/repo/", "blue", Some("trunk")));
    let rows = menu_rows(&document, Some("/work/repo"), &Checkouts::default());
    assert_eq!(rows[0].record, Some(main));
    assert_eq!(rows[0].name, "trunk (primary)");
    assert_eq!(rows[0].label, "trunk");
    assert_eq!(rows[0].color, "blue");
}

/// Legacy "extends existing row selection with Shift": a click selects one
/// row, Shift adds the range from the anchor, a plain click replaces the
/// selection and a second click on the only selected row clears it.
#[test]
fn shift_extends_the_selection_and_a_second_click_clears_it() {
    let (feature, hotfix) = (
        Some(WorktreeId::new("feature").unwrap()),
        Some(WorktreeId::new("hotfix").unwrap()),
    );
    let rows = [None, feature.clone(), hotfix.clone()];
    let mut menu = WorktreeMenu::default();
    menu.select(&rows, None, false);
    assert_eq!(menu.selected, BTreeSet::from([None]));
    menu.select(&rows, hotfix.clone(), true);
    assert_eq!(
        menu.selected,
        BTreeSet::from([None, feature.clone(), hotfix.clone()])
    );
    menu.select(&rows, feature.clone(), false);
    assert_eq!(menu.selected, BTreeSet::from([feature.clone()]));
    menu.select(&rows, feature.clone(), false);
    assert!(menu.selected.is_empty());
    // Shift without an anchor selects that row and anchors there.
    menu.select(&rows, hotfix.clone(), true);
    assert_eq!(menu.selected, BTreeSet::from([hotfix.clone()]));
    menu.select(&rows, feature.clone(), true);
    assert_eq!(menu.selected, BTreeSet::from([feature, hotfix]));
}

/// Legacy: the popover starts from `focusedWorktreeId`.
#[test]
fn the_menu_opens_with_the_focused_checkout_selected() {
    let feature = Some(WorktreeId::new("feature").unwrap());
    let rows = [None, feature.clone()];
    let mut menu = WorktreeMenu::default();
    menu.select(&rows, None, false);
    menu.open(Some(feature.clone()));
    assert_eq!(menu.selected, BTreeSet::from([feature.clone()]));
    // A click on it is the second one, and clears it.
    menu.select(&rows, feature, false);
    assert!(menu.selected.is_empty());
    menu.select(&rows, None, false);
    menu.open(None);
    assert!(menu.selected.is_empty() && menu.anchor.is_none());
}

#[test]
fn rename_and_recolor_write_conditional_record_edits() {
    let (document, feature, hotfix) = fixture();
    let current = document.worktrees[&feature].clone();
    assert_eq!(
        relabel(&document, &feature, "Feature A", "  Feature B "),
        Some(Operation::CompareWorktree {
            id: feature.clone(),
            expected: Box::new(current.clone()),
            replacement: Box::new(Worktree {
                label: Some("Feature B".into()),
                ..current.clone()
            }),
        })
    );
    // An untouched or unchanged name writes nothing; an empty one drops the
    // label so the folder name shows again.
    assert_eq!(
        relabel(&document, &feature, "Feature A", "Feature A "),
        None
    );
    assert_eq!(relabel(&document, &hotfix, "hotfix", ""), None);
    assert!(matches!(
        relabel(&document, &feature, "Feature A", ""),
        Some(Operation::CompareWorktree { replacement, .. }) if replacement.label.is_none()
    ));
    assert!(relabel(&document, &WorktreeId::new("gone").unwrap(), "x", "y").is_none());

    assert_eq!(recolor(&document, &feature, "cyan"), None);
    let Some(Operation::CompareWorktree {
        expected,
        replacement,
        ..
    }) = recolor(&document, &feature, "brightBlue")
    else {
        panic!("recolor writes a conditional edit");
    };
    assert_eq!(*expected, current);
    assert_eq!(replacement.color, "brightBlue");
    assert!(expected.same_lifecycle(&replacement));
}

/// Legacy row Discard: the selected linked worktrees when the row is one of
/// them ("Discard selected work (N)…"), else only the row's own; never the
/// primary.
#[test]
fn discard_takes_the_selected_linked_rows_or_the_row_itself() {
    let (document, feature, hotfix) = fixture();
    let rows = menu_rows(&document, Some("/work/repo"), &Checkouts::default());
    let keys: Vec<RowKey> = rows.iter().map(|row| row.key.clone()).collect();
    let mut menu = WorktreeMenu::default();
    assert_eq!(
        lifecycle::discard_targets(&menu, &rows, &rows[1]),
        std::slice::from_ref(&feature)
    );
    assert!(lifecycle::discard_targets(&menu, &rows, &rows[0]).is_empty());

    menu.select(&keys, None, false);
    menu.select(&keys, Some(hotfix.clone()), true);
    assert_eq!(
        lifecycle::discard_targets(&menu, &rows, &rows[2]),
        [feature.clone(), hotfix.clone()]
    );
    assert_eq!(lifecycle::discard_label(2), "Discard selected work (2)…");
    assert_eq!(lifecycle::discard_label(1), "Discard this work…");

    menu.select(&keys, Some(feature.clone()), false);
    assert_eq!(lifecycle::discard_targets(&menu, &rows, &rows[2]), [hotfix]);
}

#[test]
fn a_single_checkout_still_has_its_row_and_starts_every_kind_of_work() {
    let document = Document::default();
    let rows = menu_rows(&document, Some("/work/repo"), &Checkouts::default());
    assert_eq!(rows.len(), 1);
    assert!(rows[0].primary);
    let labels: Vec<_> = launch::launch_kinds()
        .map(|kind| launch::launch_label(&rows[0], kind))
        .collect();
    assert_eq!(labels.len(), 3);
    for panel in ["Files", "Terminal", "Review"] {
        assert!(labels.contains(&format!("New {panel} in repo (primary)")));
    }
}

#[test]
fn missing_worktrees_are_named_until_their_record_is_gone() {
    let (mut document, feature, hotfix) = fixture();
    let missing = BTreeSet::from([feature.clone(), hotfix.clone()]);
    let mut names = missing::missing_records(&document, &missing);
    assert_eq!(names.remove(0), (feature.clone(), "Feature A".into()));
    assert_eq!(names.len(), 1);
    document.worktrees.remove(&hotfix);
    assert_eq!(missing::missing_records(&document, &missing).len(), 1);
    assert_eq!(missing::missing_title(1), "Couldn’t find 1 branch");
    assert_eq!(missing::missing_title(2), "Couldn’t find 2 branches");
}

/// Electron `agreeToLose`: entries of missing checkouts go without a question
/// unless their panels lose work.
#[test]
fn removing_missing_entries_asks_only_about_lost_work() {
    let (_, feature, hotfix) = fixture();
    let quiet = (feature.clone(), Losses::default());
    let busy = |id: &WorktreeId, lost: &str| {
        let lost = Some(lost.to_owned());
        (
            id.clone(),
            Losses {
                lost,
                discard: Default::default(),
            },
        )
    };
    assert_eq!(
        missing::forget_question(true, std::slice::from_ref(&quiet)),
        None
    );
    let program = busy(&hotfix, "1 running program");
    assert_eq!(
        missing::forget_question(false, &[quiet, program.clone()]),
        Some((
            "Remove the saved entries of 2 missing worktrees?".into(),
            "1 running program will be lost.".into()
        ))
    );
    assert_eq!(
        missing::forget_question(true, &[program]).unwrap().0,
        "Remove this saved entry?"
    );
}
