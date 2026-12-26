//! `cate canvas note add|list|edit|remove`, `skill add|list|remove` and `area
//! list`: the items of the canvas the calling panel is on. A refusal is an RPC
//! error whose message the caller reads.
use super::*;
use cate_model::{AreaId, CanvasSkillId, MAX_NOTE_TEXT, NoteId, WorktreeId, skills::valid_folder};

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= MAX_NOTE_TEXT
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteAddRequest {
    pub text: String,
}
impl NoteAddRequest {
    pub fn valid(&self) -> bool {
        valid_text(&self.text)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteEditRequest {
    /// Its ID or a unique prefix.
    pub note: String,
    pub text: String,
}
impl NoteEditRequest {
    pub fn valid(&self) -> bool {
        valid_selector(&self.note) && valid_text(&self.text)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteRemoveRequest {
    /// Its ID or a unique prefix.
    pub note: String,
}
impl NoteRemoveRequest {
    pub fn valid(&self) -> bool {
        valid_selector(&self.note)
    }
}
/// The note a command added, changed or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteNamed {
    pub note: NoteId,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteRow {
    pub id: NoteId,
    pub text: String,
    pub author: Option<String>,
    /// The title of the area it is in.
    pub area: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasSkillAddRequest {
    /// A skill installed in the workspace.
    pub name: String,
}
impl CanvasSkillAddRequest {
    pub fn valid(&self) -> bool {
        valid_folder(&self.name)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasSkillRemoveRequest {
    /// Its ID or a unique prefix.
    pub skill: String,
}
impl CanvasSkillRemoveRequest {
    pub fn valid(&self) -> bool {
        valid_selector(&self.skill)
    }
}
/// The skill item a command added or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasSkillNamed {
    pub skill: CanvasSkillId,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasSkillRow {
    pub id: CanvasSkillId,
    pub names: Vec<String>,
    /// The title of the area it is in.
    pub area: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaRow {
    pub id: AreaId,
    pub title: String,
    /// The worktree it is bound to, while that exists.
    pub worktree: Option<WorktreeId>,
    /// The calling panel is in it.
    pub here: bool,
}

/// What `cate canvas --help` says the group is for.
pub const CANVAS_HELP: &str = "Create panels; read and write canvas notes, skills and areas";

pub const NOTE_LIST: ApiCommand = ApiCommand {
    method: ListNotes::SPEC,
    words: ["canvas", "note list"],
    help: "List the notes on the canvas",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::NoteList,
    arguments: ApiArguments::NoteList,
};
pub const NOTE_ADD: ApiCommand = ApiCommand {
    method: AddNote::SPEC,
    words: ["canvas", "note add"],
    help: "Add a note next to the calling panel; it reaches the agents people connect it to",
    access: ApiAccess::Control,
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::NoteAdd,
    ..NOTE_LIST
};
pub const NOTE_EDIT: ApiCommand = ApiCommand {
    method: EditNote::SPEC,
    words: ["canvas", "note edit"],
    help: "Replace the text of a note",
    arguments: ApiArguments::NoteEdit,
    ..NOTE_ADD
};
pub const NOTE_REMOVE: ApiCommand = ApiCommand {
    method: RemoveNote::SPEC,
    words: ["canvas", "note remove"],
    help: "Remove a note",
    arguments: ApiArguments::NoteRemove,
    ..NOTE_ADD
};
pub const SKILL_ADD: ApiCommand = ApiCommand {
    method: AddCanvasSkill::SPEC,
    words: ["canvas", "skill add"],
    help: "Put a skill of the workspace next to the calling panel; it reaches the agents people connect it to",
    arguments: ApiArguments::CanvasSkillAdd,
    ..NOTE_ADD
};
pub const SKILL_LIST: ApiCommand = ApiCommand {
    method: ListCanvasSkills::SPEC,
    words: ["canvas", "skill list"],
    help: "List the skills on the canvas",
    format: ApiFormat::CanvasSkillList,
    arguments: ApiArguments::CanvasSkillList,
    ..NOTE_LIST
};
pub const SKILL_REMOVE: ApiCommand = ApiCommand {
    method: RemoveCanvasSkill::SPEC,
    words: ["canvas", "skill remove"],
    help: "Take a skill, or a list of them, off the canvas; it stays installed",
    arguments: ApiArguments::CanvasSkillRemove,
    ..NOTE_ADD
};
pub const AREA_LIST: ApiCommand = ApiCommand {
    method: ListAreas::SPEC,
    words: ["canvas", "area list"],
    help: "List the canvas's areas; * marks the calling panel's",
    format: ApiFormat::AreaList,
    arguments: ApiArguments::AreaList,
    ..NOTE_LIST
};
