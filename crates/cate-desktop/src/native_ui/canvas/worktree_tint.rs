//! Legacy worktree identity on the canvas: with two or more ready
//! checkouts, a panel's tab title takes its worktree's color (mixed 60%
//! with the text color, legacy `PanelTitle`) and its node is outlined in
//! that color on the minimap. Single-branch work shows no tint. A Files,
//! Terminal or Review panel bound to no worktree works in the primary
//! checkout (the workspace folder) and shows its color (legacy
//! `panelCheckout`). The primary checkout has no worktree record: it is the
//! workspace root, shown in `PRIMARY_WORKTREE_COLOR`.

use super::WorkspaceCanvas;
use crate::native_ui::{
    checkout_names::{name_at, worktree_name},
    design::ActiveCateTheme,
};
use cate_model::{
    Document, PRIMARY_WORKTREE_COLOR, PanelDefinition, PanelId, PanelKind, Worktree, WorktreeId,
    WorktreeStatus,
};
use cate_protocol::repository_rpc::Checkouts;
use gpui_kit::{App, Hsla, Rgba};

/// Whether a worktree at `path` is the workspace folder `root`.
pub(super) fn is_root(path: &str, root: Option<&str>) -> bool {
    root.is_some_and(|root| root.trim_end_matches('/') == path.trim_end_matches('/'))
}

/// The color key of the primary checkout at `root`, when the root is known.
fn primary_key<'a>(document: &'a Document, root: Option<&str>) -> Option<&'a str> {
    root?;
    Some(
        document
            .worktrees
            .values()
            .find(|worktree| is_root(&worktree.path, root))
            .map_or(PRIMARY_WORKTREE_COLOR, |worktree| worktree.color.as_str()),
    )
}

/// The ready worktree records other than the primary checkout,
/// in the order of their paths, as Git lists them.
fn linked_ready<'a>(
    document: &'a Document,
    root: Option<&'a str>,
) -> impl Iterator<Item = (&'a WorktreeId, &'a Worktree)> {
    let mut linked: Vec<_> = document
        .worktrees
        .iter()
        .filter(|(_, worktree)| {
            worktree.status == WorktreeStatus::Ready && !is_root(&worktree.path, root)
        })
        .collect();
    linked.sort_by(|(_, a), (_, b)| a.path.cmp(&b.path));
    linked.into_iter()
}

/// The number of ready checkouts: the primary one (when `root` is known)
/// and the ready linked worktrees.
fn ready_checkouts(document: &Document, root: Option<&str>) -> usize {
    usize::from(root.is_some()) + linked_ready(document, root).count()
}

/// The checkout `panel` works in, as a menu row key (`None` is the primary),
/// while two or more checkouts are ready (legacy `parallelWorktrees`). A
/// checkout-bound panel without a worktree works in the primary one, at
/// `root`.
pub(super) fn panel_checkout(
    document: &Document,
    panel: &PanelId,
    root: Option<&str>,
) -> Option<Option<WorktreeId>> {
    if ready_checkouts(document, root) < 2 {
        return None;
    }
    let panel = document.panels.get(panel)?;
    match &panel.worktree {
        Some(id) => {
            let worktree = document.worktrees.get(id)?;
            (worktree.status == WorktreeStatus::Ready)
                .then(|| (!is_root(&worktree.path, root)).then(|| id.clone()))
        }
        None => (root.is_some()
            && matches!(
                panel.kind,
                PanelKind::Editor | PanelKind::Terminal | PanelKind::Review
            ))
        .then_some(None),
    }
}

/// The color key of `checkout`.
fn checkout_key<'a>(
    document: &'a Document,
    checkout: &Option<WorktreeId>,
    root: Option<&str>,
) -> Option<&'a str> {
    match checkout {
        Some(id) => Some(document.worktrees.get(id)?.color.as_str()),
        None => primary_key(document, root),
    }
}

/// The color key of the checkout `panel` works in.
pub(in crate::native_ui) fn tint_key<'a>(
    document: &'a Document,
    panel: &PanelId,
    root: Option<&str>,
) -> Option<&'a str> {
    checkout_key(document, &panel_checkout(document, panel, root)?, root)
}

/// The ready checkouts a new panel can work in, as legacy
/// `worktreeChoices` labels them: the primary (the workspace folder, `root`;
/// `None`, since a panel there binds no worktree, legacy
/// `boundWorktreeId`) first, then each ready worktree; none unless there
/// are two or more.
pub(super) fn worktree_choices(
    document: &Document,
    root: Option<&str>,
    git: &Checkouts,
) -> Vec<(Option<WorktreeId>, String)> {
    let mut choices = checkout_rows(document, root, git);
    if choices.len() < 2 {
        choices.clear();
    }
    choices
}

/// The same checkouts, also when there is only one.
pub(super) fn checkout_rows(
    document: &Document,
    root: Option<&str>,
    git: &Checkouts,
) -> Vec<(Option<WorktreeId>, String)> {
    let primary = root.map(|root| {
        let name = name_at(document, root, git);
        (None, format!("{name} (primary)"))
    });
    let linked = linked_ready(document, root)
        .map(|(id, worktree)| (Some(id.clone()), worktree_name(worktree, git)));
    primary.into_iter().chain(linked).collect()
}

/// The workspace folder on its runtime machine, which the primary
/// worktree's path names; unknown for a direct workspace.
pub(in crate::native_ui) fn folder_root(folder: &cate_desktop::DesktopWorkspace) -> Option<&str> {
    match folder {
        cate_desktop::DesktopWorkspace::Local(path) => path.to_str(),
        cate_desktop::DesktopWorkspace::Remote { folder, .. } => Some(folder),
        cate_desktop::DesktopWorkspace::Direct { .. } => None,
    }
}

/// The workspace folder, also of a direct workspace once its runtime told.
fn checkout_root<'a>(
    folder: &'a cate_desktop::DesktopWorkspace,
    git: &'a Checkouts,
) -> Option<&'a str> {
    folder_root(folder).or(git.primary.as_ref().map(|primary| primary.path.as_str()))
}

/// The checkouts a new panel of `folder`'s workspace can work in, for the
/// palette's "New … in …" rows (legacy `commandItems`).
pub(in crate::native_ui) fn checkout_choices(
    document: &Document,
    folder: &cate_desktop::DesktopWorkspace,
    git: &Checkouts,
) -> Vec<(Option<WorktreeId>, String)> {
    worktree_choices(document, checkout_root(folder, git), git)
}

impl WorkspaceCanvas {
    pub(super) fn workspace_root(&self) -> Option<&str> {
        checkout_root(&self.folder, self.git_checkouts())
    }

    pub(super) fn git_checkouts(&self) -> &Checkouts {
        self.dock_state.worktree_menu.checkouts()
    }

    /// The worktree submenu of a new `definition` panel (legacy creation
    /// menus), empty unless the type runs in a checkout and there are several;
    /// `None` is the primary checkout.
    pub(super) fn worktree_choices(
        &self,
        definition: &PanelDefinition,
    ) -> Vec<(Option<WorktreeId>, String)> {
        if !definition.in_worktree {
            return Vec::new();
        }
        worktree_choices(&self.document, self.workspace_root(), self.git_checkouts())
    }

    /// The theme color of `panel`'s worktree, when it shows one.
    pub(super) fn worktree_tint(&self, panel: &PanelId, cx: &App) -> Option<Hsla> {
        cx.cate()
            .worktree_color(tint_key(&self.document, panel, self.workspace_root())?)
    }

    /// The theme color of `checkout` (`None` is the primary).
    pub(super) fn checkout_color(&self, checkout: &Option<WorktreeId>, cx: &App) -> Option<Hsla> {
        let key = checkout_key(&self.document, checkout, self.workspace_root())?;
        cx.cate().worktree_color(key)
    }
}

/// `share` of `tint` over `base`, like CSS `color-mix`.
pub(in crate::native_ui) fn mix(tint: Hsla, base: Hsla, share: f32) -> Hsla {
    let (a, b) = (Rgba::from(tint), Rgba::from(base));
    let lerp = |x: f32, y: f32| x * share + y * (1.0 - share);
    Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    }
    .into()
}

#[cfg(test)]
mod phase2_desktop_worktree_toolbar;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::checkout_names::folder_name;
    use cate_model::Panel;

    fn worktree(color: &str, status: WorktreeStatus) -> Worktree {
        Worktree {
            path: format!("/w/{color}"),
            color: color.into(),
            label: None,
            pr_number: None,
            status,
        }
    }

    #[test]
    fn a_paired_workspace_offers_its_primary_checkout_by_branch() {
        let place = |path: &str, branch: &str| cate_protocol::repository_rpc::CheckoutPlace {
            path: path.into(),
            branch: Some(branch.into()),
        };
        let git = Checkouts {
            primary: Some(place("/w/repo", "trunk")),
            linked: vec![place("/w/cyan", "topic")],
            missing: Default::default(),
        };
        let mut document = Document::default();
        let id = WorktreeId::new("cyan").unwrap();
        document
            .worktrees
            .insert(id.clone(), worktree("cyan", WorktreeStatus::Ready));
        let folder = cate_desktop::DesktopWorkspace::Direct {
            scope: [1; 32],
            workspace: None,
        };
        assert_eq!(
            checkout_choices(&document, &folder, &git),
            [
                (None, "trunk (primary)".to_owned()),
                (Some(id), "topic".to_owned())
            ]
        );
    }

    #[test]
    #[ignore = "gap: paths-windows-workspace-root-aliases"]
    fn worktree_root_matching_accepts_different_windows_spellings() {
        assert!(is_root("/Users/A/", Some("/Users/A")));
        assert!(!is_root("/Users/A/", Some("/users/a")));
        assert!(is_root(r"c:\proj", Some(r"c:\proj")));
        assert!(
            is_root("C:/Proj/", Some(r"c:\proj")),
            "the worktree and workspace root aliases must denote the same checkout"
        );
    }

    #[test]
    #[ignore = "gap: paths-windows-worktree-basename"]
    fn worktree_folder_labels_take_the_last_named_segment_of_either_style() {
        assert_eq!(folder_name("/a/b/"), "b");
        assert_eq!(folder_name("C:/Users/foo/proj"), "proj");
        assert_eq!(folder_name(r"C:\Users\foo\proj"), "proj");
    }

    #[test]
    fn only_parallel_ready_worktrees_tint_their_panels() {
        let mut document = Document::default();
        let panel = PanelId::new("terminal").unwrap();
        let plain = PanelId::new("plain").unwrap();
        let feature = WorktreeId::new("feature").unwrap();
        for (id, worktree) in [(&panel, Some(feature.clone())), (&plain, None)] {
            document.panels.insert(
                id.clone(),
                Panel {
                    kind: PanelKind::Terminal,
                    title: "Terminal".into(),
                    canvas: None,
                    worktree,
                    fields: Default::default(),
                },
            );
        }
        document
            .worktrees
            .insert(feature.clone(), worktree("green", WorktreeStatus::Ready));
        assert_eq!(
            tint_key(&document, &panel, None),
            None,
            "one worktree: no tint"
        );
        let main = WorktreeId::new("main").unwrap();
        document
            .worktrees
            .insert(main.clone(), worktree("blue", WorktreeStatus::Creating));
        assert_eq!(
            tint_key(&document, &panel, None),
            None,
            "a worktree still being made"
        );
        document.worktrees.get_mut(&main).unwrap().status = WorktreeStatus::Ready;
        assert_eq!(tint_key(&document, &panel, None), Some("green"));
        assert_eq!(tint_key(&document, &plain, None), None);
        // Without a worktree, a terminal works in the primary checkout.
        assert_eq!(tint_key(&document, &plain, Some("/w/blue/")), Some("blue"));
        // The lens tells checkouts apart; a panel bound to the primary's
        // record works in the primary.
        let checkout = |panel, root| panel_checkout(&document, panel, root);
        assert_eq!(checkout(&panel, None), Some(Some(feature.clone())));
        assert_eq!(checkout(&plain, None), None);
        assert_eq!(checkout(&plain, Some("/w/blue")), Some(None));
        assert_eq!(checkout(&panel, Some("/w/green/")), Some(None));
        // A browser is in no checkout.
        document.panels.get_mut(&plain).unwrap().kind = PanelKind::Browser;
        assert_eq!(tint_key(&document, &plain, Some("/w/blue")), None);
    }

    #[test]
    fn terminals_offer_ready_worktrees_with_the_primary_first() {
        let mut document = Document::default();
        let insert = |document: &mut Document, id: &str, path: &str, label: Option<&str>| {
            document.worktrees.insert(
                WorktreeId::new(id).unwrap(),
                Worktree {
                    path: path.into(),
                    color: "cyan".into(),
                    label: label.map(str::to_owned),
                    pr_number: None,
                    status: WorktreeStatus::Ready,
                },
            );
        };
        assert!(worktree_choices(&document, Some("/repo"), &Checkouts::default()).is_empty());
        insert(
            &mut document,
            "a-feature",
            "/repo/.worktrees/feature/",
            None,
        );
        // The primary checkout has no record; picking it binds no worktree.
        assert_eq!(
            worktree_choices(&document, Some("/repo/"), &Checkouts::default()),
            [
                (None, "repo (primary)".into()),
                (
                    Some(WorktreeId::new("a-feature").unwrap()),
                    "feature".into()
                ),
            ]
        );
        // A record naming the root is the primary row, not a second one.
        insert(&mut document, "b-main", "/repo", None);
        insert(&mut document, "c-fix", "/elsewhere/fix", Some("Hotfix"));
        let labels: Vec<_> = worktree_choices(&document, Some("/repo/"), &Checkouts::default())
            .into_iter()
            .map(|(_, label)| label)
            .collect();
        // In the order of their paths, not of their names or IDs.
        assert_eq!(labels, ["repo (primary)", "Hotfix", "feature"]);
        // A direct workspace names no primary.
        assert_eq!(
            worktree_choices(&document, None, &Checkouts::default())[0].1,
            "Hotfix"
        );
    }

    #[test]
    fn launch_menu_excludes_a_preparing_checkout_until_it_is_ready() {
        let mut document = Document::default();
        let feature = WorktreeId::new("feature").unwrap();
        let preparing = WorktreeId::new("preparing").unwrap();
        for (id, label, status) in [
            (&feature, "feat", WorktreeStatus::Ready),
            (&preparing, "new", WorktreeStatus::Creating),
        ] {
            document.worktrees.insert(
                id.clone(),
                Worktree {
                    path: format!("/repo/.cate/worktrees/{}", id.as_str()),
                    color: "cyan".into(),
                    label: Some(label.into()),
                    pr_number: None,
                    status,
                },
            );
        }
        assert_eq!(
            worktree_choices(&document, Some("/repo"), &Checkouts::default()),
            [
                (None, "repo (primary)".into()),
                (Some(feature.clone()), "feat".into()),
            ]
        );
        document.worktrees.get_mut(&preparing).unwrap().status = WorktreeStatus::Ready;
        assert_eq!(
            worktree_choices(&document, Some("/repo"), &Checkouts::default()),
            [
                (None, "repo (primary)".into()),
                (Some(feature), "feat".into()),
                (Some(preparing), "new".into()),
            ]
        );
    }

    #[test]
    fn the_primary_checkout_shows_the_reserved_color_without_a_record() {
        let mut document = Document::default();
        let plain = PanelId::new("plain").unwrap();
        document.panels.insert(
            plain.clone(),
            Panel {
                kind: PanelKind::Terminal,
                title: "Terminal".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
        );
        document.worktrees.insert(
            WorktreeId::new("feature").unwrap(),
            worktree("cyan", WorktreeStatus::Ready),
        );
        assert_eq!(
            tint_key(&document, &plain, Some("/repo")),
            Some(PRIMARY_WORKTREE_COLOR)
        );
        assert_eq!(tint_key(&document, &plain, None), None);
    }

    #[test]
    fn mix_weights_the_tint() {
        let red: Hsla = Rgba {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        }
        .into();
        let white: Hsla = Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        }
        .into();
        let mixed = Rgba::from(mix(red, white, 0.6));
        assert!(
            (mixed.r - 1.0).abs() < 1e-3 && (mixed.g - 0.4).abs() < 1e-3,
            "{mixed:?}"
        );
    }
}
