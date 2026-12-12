//! Each Files view (a canvas Files panel) owns its directory listing,
//! workspace search, editor commands and watches on the shared workspace
//! connection, so several views stay live side by side.

use super::path_watch::PathWatch;
use cate_client::{
    DirectoryAttachment, DirectoryConnection, DirectoryConnectionIssue, DirectoryListingIds,
    DirectoryState, DirectoryWatchRetry, EditorConnection, EditorWatch, WorkspaceSearchAttachment,
    WorkspaceSearchConnection, WorkspaceSearchIds, WorkspaceSearchIssue,
};
use std::collections::BTreeMap;
use tokio::time::Instant;

/// A Files view on a workspace connection, chosen by its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FilesView(u64);

impl FilesView {
    pub const fn new(view: u64) -> Self {
        Self(view)
    }
}

#[derive(Default)]
pub(super) struct FilesLane {
    pub directories: DirectoryConnection,
    pub directory_generation: Option<DirectoryAttachment>,
    pub directory_watch_retry: Option<(DirectoryWatchRetry, Instant)>,
    pub search: WorkspaceSearchConnection,
    pub search_generation: Option<WorkspaceSearchAttachment>,
    pub editor: Box<EditorConnection>,
    pub editor_watch: EditorWatch,
    pub editor_watch_retry: Option<Instant>,
    pub path_watch: PathWatch,
    released: bool,
}

impl FilesLane {
    fn attach(&mut self) -> Result<(), FilesLaneIssue> {
        self.directory_generation = Some(self.directories.attach()?);
        self.search_generation = Some(self.search.attach()?);
        Ok(())
    }

    fn connection_lost(&mut self) {
        self.editor.connection_lost();
        self.editor_watch.connection_lost();
        self.editor_watch_retry = None;
        self.path_watch = PathWatch::default();
        self.directory_watch_retry = None;
        if let Some(attachment) = self.directory_generation.take() {
            self.directories.connection_lost(attachment);
        }
        if let Some(attachment) = self.search_generation.take() {
            self.search.connection_lost(attachment);
        }
    }

    /// Its runtime listing, search and watches are closed and any capture was released.
    fn settled(&self) -> bool {
        matches!(
            self.directories.state(),
            DirectoryState::Idle | DirectoryState::Disconnected
        ) && self.search.idle()
            && self.editor_watch.idle()
            && self.path_watch.idle()
            && !self.editor.capture_in_flight()
    }
}

pub(super) enum FilesLaneIssue {
    Directory(DirectoryConnectionIssue),
    Search(WorkspaceSearchIssue),
}

impl From<DirectoryConnectionIssue> for FilesLaneIssue {
    fn from(issue: DirectoryConnectionIssue) -> Self {
        Self::Directory(issue)
    }
}

impl From<WorkspaceSearchIssue> for FilesLaneIssue {
    fn from(issue: WorkspaceSearchIssue) -> Self {
        Self::Search(issue)
    }
}

/// The Files views of one workspace connection. Listing and search IDs are
/// connection-wide, so the views draw them from one source. A view is never
/// reused, so a released lane's late replies never reach a new view.
#[derive(Default)]
pub(super) struct FilesLanes {
    lanes: BTreeMap<FilesView, FilesLane>,
    last_view: u64,
    listing_ids: DirectoryListingIds,
    search_ids: WorkspaceSearchIds,
    attached: bool,
}

impl FilesLanes {
    /// A view this connection has not handed out before.
    pub fn new_view(&mut self) -> FilesView {
        self.last_view += 1;
        FilesView(self.last_view)
    }

    pub fn get(&self, view: FilesView) -> Option<&FilesLane> {
        self.lanes.get(&view).filter(|lane| !lane.released)
    }

    pub fn get_mut(&mut self, view: FilesView) -> Option<&mut FilesLane> {
        self.lanes.get_mut(&view).filter(|lane| !lane.released)
    }

    /// The view's lane, opened (and attached while connected) on first use.
    pub fn open(&mut self, view: FilesView) -> Result<&mut FilesLane, FilesLaneIssue> {
        Self::open_lane(&mut self.lanes, self.attached, view)
    }

    fn open_lane(
        lanes: &mut BTreeMap<FilesView, FilesLane>,
        attached: bool,
        view: FilesView,
    ) -> Result<&mut FilesLane, FilesLaneIssue> {
        let lane = lanes.entry(view).or_default();
        if attached && lane.directory_generation.is_none() {
            lane.attach()?;
        }
        Ok(lane)
    }

    /// The view's lane with the connection's listing IDs.
    pub fn open_listing(
        &mut self,
        view: FilesView,
    ) -> Result<(&mut FilesLane, &mut DirectoryListingIds), FilesLaneIssue> {
        Self::open_lane(&mut self.lanes, self.attached, view)
            .map(|lane| (lane, &mut self.listing_ids))
    }

    /// The view's lane with the connection's search IDs.
    pub fn open_search(
        &mut self,
        view: FilesView,
    ) -> Result<(&mut FilesLane, &mut WorkspaceSearchIds), FilesLaneIssue> {
        Self::open_lane(&mut self.lanes, self.attached, view)
            .map(|lane| (lane, &mut self.search_ids))
    }

    /// The view is gone: its lane retires once its listing and search close.
    pub fn release(&mut self, view: FilesView) {
        if let Some(lane) = self.lanes.get_mut(&view) {
            lane.released = true;
        }
    }

    pub fn prune(&mut self) {
        self.lanes
            .retain(|_, lane| !lane.released || !lane.settled());
    }

    pub fn attach(&mut self) -> Result<(), FilesLaneIssue> {
        self.attached = true;
        for lane in self.lanes.values_mut() {
            lane.attach()?;
        }
        Ok(())
    }

    pub fn connection_lost(&mut self) {
        self.attached = false;
        self.lanes.retain(|_, lane| !lane.released);
        for lane in self.lanes.values_mut() {
            lane.connection_lost();
        }
    }

    pub fn editor_capture_in_flight(&self) -> bool {
        self.lanes
            .values()
            .any(|lane| lane.editor.capture_in_flight())
    }

    pub fn lanes_mut(&mut self) -> impl Iterator<Item = (FilesView, &mut FilesLane)> {
        self.lanes.iter_mut().map(|(view, lane)| (*view, lane))
    }

    /// Any lane, released or not, still routing replies.
    pub fn routed(&mut self, view: FilesView) -> Option<&mut FilesLane> {
        self.lanes.get_mut(&view)
    }

    pub fn next_editor_watch_retry(&self) -> Option<Instant> {
        self.lanes
            .values()
            .filter_map(|lane| lane.editor_watch_retry)
            .min()
    }

    pub fn next_directory_watch_retry(&mut self) -> Option<Instant> {
        for lane in self.lanes.values_mut() {
            if lane.directory_watch_retry.map(|(retry, _)| retry) != lane.directories.watch_retry()
            {
                lane.directory_watch_retry = lane.directories.watch_retry().map(|retry| {
                    (
                        retry,
                        Instant::now() + std::time::Duration::from_millis(250),
                    )
                });
            }
        }
        self.lanes
            .values()
            .filter_map(|lane| lane.directory_watch_retry.map(|(_, at)| at))
            .min()
    }
}
