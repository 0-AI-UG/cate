//! What a checkout is called wherever it is listed (Electron
//! `worktreeLabel`): its label, else the branch it is on, else its folder.

use cate_model::{Document, Worktree};
use cate_protocol::repository_rpc::Checkouts;

fn same_folder(left: &str, right: &str) -> bool {
    left.trim_end_matches('/') == right.trim_end_matches('/')
}

/// The last component of `path`, or `path` itself.
pub fn folder_name(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// The branch the checkout at `path` is on, as Git told the runtime last.
pub fn branch_at<'a>(git: &'a Checkouts, path: &str) -> Option<&'a str> {
    git.primary
        .iter()
        .chain(&git.linked)
        .find(|place| same_folder(&place.path, path))?
        .branch
        .as_deref()
}

/// The label a person gave the checkout at `path`.
fn label_at<'a>(document: &'a Document, path: &str) -> Option<&'a str> {
    document
        .worktrees
        .values()
        .find(|worktree| same_folder(&worktree.path, path))
        .and_then(label)
}

fn label(worktree: &Worktree) -> Option<&str> {
    worktree.label.as_deref().filter(|label| !label.is_empty())
}

pub fn worktree_name(worktree: &Worktree, git: &Checkouts) -> String {
    label(worktree)
        .or_else(|| branch_at(git, &worktree.path))
        .map_or_else(|| folder_name(&worktree.path), str::to_owned)
}

/// The name of whatever checkout is at `path`, also one without a record.
pub fn name_at(document: &Document, path: &str, git: &Checkouts) -> String {
    label_at(document, path)
        .or_else(|| branch_at(git, path))
        .map_or_else(|| folder_name(path), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{WorktreeId, WorktreeStatus};
    use cate_protocol::repository_rpc::CheckoutPlace;

    #[test]
    fn a_checkout_is_named_by_its_label_then_its_branch_then_its_folder() {
        let place = |path: &str, branch: Option<&str>| CheckoutPlace {
            path: path.into(),
            branch: branch.map(str::to_owned),
        };
        let git = Checkouts {
            primary: Some(place("/work/repo", Some("trunk"))),
            linked: vec![place("/work/a", Some("fix/a")), place("/work/b", None)],
            missing: Default::default(),
        };
        let mut document = Document::default();
        let mut worktree = Worktree {
            path: "/work/a/".into(),
            color: "cyan".into(),
            label: Some("Feature A".into()),
            pr_number: None,
            status: WorktreeStatus::Ready,
        };
        assert_eq!(worktree_name(&worktree, &git), "Feature A");
        document
            .worktrees
            .insert(WorktreeId::new("a").unwrap(), worktree.clone());
        assert_eq!(name_at(&document, "/work/a", &git), "Feature A");
        worktree.label = Some(String::new());
        assert_eq!(worktree_name(&worktree, &git), "fix/a");
        assert_eq!(worktree_name(&worktree, &Checkouts::default()), "a");
        assert_eq!(name_at(&document, "/work/b", &git), "b");
        assert_eq!(name_at(&document, "/work/repo", &git), "trunk");
    }
}
