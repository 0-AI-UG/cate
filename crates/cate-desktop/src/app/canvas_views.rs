//! Where this device last looked on each canvas of each workspace (legacy
//! `workspace-views`). It never reaches the runtime.

use super::DesktopWorkspace;
use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock};
use cate_model::{CanvasId, Point};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

/// Workspaces remembered, the latest first.
const MAX_WORKSPACES: usize = 100;
const MAX_CANVASES: usize = 256;
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// The canvas point at the scene's top-left, and the zoom.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasView {
    pub origin: Point,
    pub zoom: f64,
}

impl CanvasView {
    fn valid(&self) -> bool {
        self.origin.x.is_finite()
            && self.origin.y.is_finite()
            && self.zoom.is_finite()
            && self.zoom > 0.0
    }
}

pub type CanvasViews = BTreeMap<CanvasId, CanvasView>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceViews {
    workspace: DesktopWorkspace,
    canvases: CanvasViews,
}

type Stored = Vec<WorkspaceViews>;

fn store(directory: &Path) -> io::Result<JsonStore<Stored>> {
    JsonStore::new(
        &directory.join("workspace-views.json"),
        MAX_BYTES,
        |stored: &Stored| {
            stored.len() <= MAX_WORKSPACES
                && stored.iter().all(|entry| {
                    entry.canvases.len() <= MAX_CANVASES
                        && entry.canvases.values().all(CanvasView::valid)
                })
        },
    )
    .map_err(io::Error::other)
}

fn load(directory: &Path) -> io::Result<Stored> {
    Ok(store(directory)?
        .load_by_key(&Default::default())
        .map_err(io::Error::other)?
        .unwrap_or_default())
}

pub(super) fn all(directory: &Path) -> io::Result<Vec<(DesktopWorkspace, CanvasViews)>> {
    Ok(load(directory)?
        .into_iter()
        .map(|entry| (entry.workspace, entry.canvases))
        .collect())
}

/// Lays `changed` over the workspace's remembered views: another window may
/// have saved its other canvases.
pub(super) fn remember(
    directory: &Path,
    workspace: DesktopWorkspace,
    changed: CanvasViews,
) -> io::Result<()> {
    let _lock = PrivateFileLock::try_acquire(
        &directory.join("workspace-views.lock"),
        FileLockMode::Exclusive,
    )?;
    let mut stored = load(directory)?;
    let mut canvases = stored
        .iter()
        .position(|entry| entry.workspace == workspace)
        .map(|index| stored.remove(index).canvases)
        .unwrap_or_default();
    for (canvas, view) in changed {
        if view.valid() && (canvases.len() < MAX_CANVASES || canvases.contains_key(&canvas)) {
            canvases.insert(canvas, view);
        }
    }
    stored.insert(
        0,
        WorkspaceViews {
            workspace,
            canvases,
        },
    );
    stored.truncate(MAX_WORKSPACES);
    store(directory)?.save(&stored).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    fn view(x: f64) -> CanvasView {
        CanvasView {
            origin: Point { x, y: -2.5 },
            zoom: 0.5,
        }
    }

    #[test]
    fn views_are_kept_per_workspace_and_canvas() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let canvas = |name: &str| CanvasId::new(name).unwrap();
        let first = DesktopWorkspace::Local("/first".into());
        let second = DesktopWorkspace::Local("/second".into());
        assert!(all(root).unwrap().is_empty());
        remember(root, first.clone(), [(canvas("a"), view(1.0))].into()).unwrap();
        remember(root, second.clone(), [(canvas("a"), view(2.0))].into()).unwrap();
        // Another canvas of the same workspace keeps the first one.
        remember(root, first.clone(), [(canvas("b"), view(3.0))].into()).unwrap();
        assert_eq!(
            all(root).unwrap(),
            [
                (
                    first,
                    CanvasViews::from([(canvas("a"), view(1.0)), (canvas("b"), view(3.0))])
                ),
                (
                    second.clone(),
                    CanvasViews::from([(canvas("a"), view(2.0))])
                ),
            ]
        );
        // A camera that cannot be shown is not stored.
        remember(root, second, [(canvas("a"), view(f64::NAN))].into()).unwrap();
        assert_eq!(all(root).unwrap()[0].1[&canvas("a")], view(2.0));
    }
}
