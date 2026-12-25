use super::*;
use crate::native_ui::canvas::Losses;
use crate::native_ui::design::palette;
use cate_model::{Panel, PanelId, PanelKind};

fn worktree(path: &str, color: &str, label: Option<&str>) -> Worktree {
    Worktree {
        path: path.into(),
        color: color.into(),
        label: label.map(Into::into),
        pr_number: None,
        status: WorktreeStatus::Ready,
    }
}

fn terminal(worktree: Option<&WorktreeId>) -> Panel {
    Panel {
        kind: PanelKind::Terminal,
        title: "Terminal".into(),
        canvas: None,
        worktree: worktree.cloned(),
        fields: Default::default(),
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

/// Legacy "lists worktrees with open panel counts and launches a terminal
/// on this canvas": primary first, each row with its color and the number
/// of terminals bound to it, which the launch button announces. Unbound
/// terminals in the primary checkout are not counted, as in legacy.
#[test]
fn rows_list_the_primary_first_with_open_terminal_counts() {
    let (mut document, feature, hotfix) = fixture();
    for (index, panel) in [
        terminal(Some(&feature)),
        terminal(Some(&feature)),
        terminal(None),
    ]
    .into_iter()
    .enumerate()
    {
        document
            .panels
            .insert(PanelId::new(format!("p{index}")).unwrap(), panel);
    }
    let rows = menu_rows(&document, Some("/work/repo"), &Checkouts::default());
    assert_eq!(
        rows.iter()
            .map(|row| (
                row.key.clone(),
                row.name.as_str(),
                row.color.as_str(),
                row.open.clone()
            ))
            .collect::<Vec<_>>(),
        [
            (None, "repo (primary)", PRIMARY_WORKTREE_COLOR, vec![]),
            (
                Some(feature.clone()),
                "Feature A",
                "cyan",
                vec![(SpawnKind::Terminal, 2)]
            ),
            (Some(hotfix.clone()), "hotfix", "magenta", vec![]),
        ]
    );
    assert!(rows[0].primary && rows[0].record.is_none());
    assert_eq!(rows[0].label, "repo");
    assert_eq!(rows[1].record, Some(feature));
    assert_eq!(
        rows.iter()
            .map(|row| launch::launch_label(row, SpawnKind::Terminal))
            .collect::<Vec<_>>(),
        [
            "New Terminal in repo (primary)",
            "New Terminal in Feature A (2 open panels)",
            "New Terminal in hotfix",
        ]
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
fn a_primary_with_a_record_is_editable_and_counts_its_bound_terminals() {
    let (mut document, _, _) = fixture();
    let main = WorktreeId::new("main").unwrap();
    document
        .worktrees
        .insert(main.clone(), worktree("/work/repo/", "blue", Some("trunk")));
    document
        .panels
        .insert(PanelId::new("bound").unwrap(), terminal(Some(&main)));
    let rows = menu_rows(&document, Some("/work/repo"), &Checkouts::default());
    assert_eq!(rows[0].record, Some(main));
    assert_eq!(rows[0].name, "trunk (primary)");
    assert_eq!(rows[0].label, "trunk");
    assert_eq!(rows[0].color, "blue");
    assert_eq!(rows[0].open, [(SpawnKind::Terminal, 1)]);
    assert_eq!(
        launch::launch_label(&rows[0], SpawnKind::Terminal),
        "New Terminal in trunk (primary) (1 open panel)"
    );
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

#[test]
fn the_palette_drops_keys_that_resolve_to_a_color_already_shown() {
    let red = gpui_kit::rgb(0xff0000).into();
    let blue = gpui_kit::rgb(0x0000ff).into();
    let options = palette(|key| match key {
        "green" | "brightGreen" => Some(red),
        "blue" => Some(blue),
        _ => None,
    });
    assert_eq!(options, [("green", red), ("blue", blue)]);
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
