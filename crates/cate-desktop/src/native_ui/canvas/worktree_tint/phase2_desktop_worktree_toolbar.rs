use super::{Checkouts, Document, WorktreeId, worktree_choices};
use cate_model::{Worktree, WorktreeStatus};

#[test]
fn terminal_launch_choices_drop_a_removing_checkout_and_restore_it_if_retained() {
    let mut document = Document::default();
    let feature = WorktreeId::new("feature").unwrap();
    let hotfix = WorktreeId::new("hotfix").unwrap();
    for (id, label, path) in [
        (&feature, "Feature A", "/workspace/feature"),
        (&hotfix, "Hotfix", "/workspace/hotfix"),
    ] {
        document.worktrees.insert(
            id.clone(),
            Worktree {
                path: path.into(),
                color: "cyan".into(),
                label: Some(label.into()),
                pr_number: None,
                status: WorktreeStatus::Ready,
            },
        );
    }

    let root = Some("/workspace");
    let choices = [
        (None, "workspace (primary)".to_owned()),
        (Some(feature.clone()), "Feature A".to_owned()),
        (Some(hotfix.clone()), "Hotfix".to_owned()),
    ];
    assert_eq!(
        worktree_choices(&document, root, &Checkouts::default()),
        choices
    );

    document.worktrees.get_mut(&feature).unwrap().status = WorktreeStatus::Removing;
    assert_eq!(
        worktree_choices(&document, root, &Checkouts::default()),
        [choices[0].clone(), choices[2].clone()]
    );
    assert!(document.worktrees.contains_key(&feature));

    document.worktrees.get_mut(&feature).unwrap().status = WorktreeStatus::Ready;
    assert_eq!(
        worktree_choices(&document, root, &Checkouts::default()),
        choices
    );
}
