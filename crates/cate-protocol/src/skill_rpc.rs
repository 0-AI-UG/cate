//! The skills of a workspace. They are read, fetched and written in a trusted
//! workspace only.

use cate_model::{
    EpochId,
    skills::{
        SkillEntry, SkillRepo, SkillRepoPreview, SkillSources, SkillToInstall, WorkspaceSkills,
        valid_folder,
    },
};
use serde::{Deserialize, Serialize};

crate::rpc::methods! {
    include [];
    Installed, INSTALLED, "skill.installed", Option<SkillsCursor> => SkillsUpdate, Workspace, 35000;
    Rescan, RESCAN, "skill.rescan", () => (), Workspace, 15000;
    Index, INDEX, "skill.index", SkillIndexRequest => SkillIndexPage, Workspace, 60000;
    Install, INSTALL, "skill.install", SkillToInstall => SkillNamed, Workspace, 180000;
    Uninstall, UNINSTALL, "skill.uninstall", SkillNamed => (), Workspace, 30000;
    Sources, SOURCES, "skill.sources", () => SkillSources, Workspace, 60000;
    PreviewSource, PREVIEW_SOURCE, "skill.previewSource", SkillRepo => SkillRepoPreview, Workspace, 60000;
    AddSource, ADD_SOURCE, "skill.addSource", SkillRepo => (), Workspace, 15000;
    RemoveSource, REMOVE_SOURCE, "skill.removeSource", SkillSourceNamed => (), Workspace, 15000;
    RestoreSources, RESTORE_SOURCES, "skill.restoreSources", () => (), Workspace, 15000;
}

/// Room for the entries of one index page, well inside a control message.
pub const MAX_INDEX_PAGE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsCursor {
    pub epoch: EpochId,
    pub revision: u64,
}

/// The workspace's skills as they are now. Without a cursor the answer comes
/// at once, else when they moved on from it or nothing happened for a while.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsUpdate {
    pub cursor: SkillsCursor,
    /// Absent when the cursor is still current.
    pub skills: Option<WorkspaceSkills>,
}

/// The catalog, page by page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillIndexRequest {
    /// Read the index and the added repositories again.
    pub refresh: bool,
    pub after: Option<SkillIndexCursor>,
}

/// Where the next page starts, in the catalog a first page began.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillIndexCursor {
    pub revision: String,
    pub offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillIndexPage {
    pub skills: Vec<SkillEntry>,
    pub next: Option<SkillIndexCursor>,
}

/// A skill of the workspace by its folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillNamed {
    pub name: String,
}

impl SkillNamed {
    pub fn valid(&self) -> bool {
        valid_folder(&self.name)
    }
}

/// A repository as `owner/name`, whoever brought it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSourceNamed {
    pub repo: String,
}

impl SkillSourceNamed {
    pub fn valid(&self) -> bool {
        SkillRepo {
            repo: self.repo.clone(),
            reference: None,
            path: None,
        }
        .valid()
    }
}
