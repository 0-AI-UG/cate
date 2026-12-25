//! What a canvas holds besides its nodes: areas, notes and skills. They are
//! records with a rect, not panels. An ID is unique among the items of its
//! kind on every canvas, because a relation names an item by its ID alone.

use super::*;
use std::collections::BTreeSet;

/// The longest name (an area's title, a note's author, a skill) and note text
/// the document keeps, in characters.
pub const MAX_ITEM_NAME: usize = 200;
pub const MAX_NOTE_TEXT: usize = 20_000;
const MAX_ITEM_COLOR: usize = 64;

/// The size of an item with one skill, and the header, rows and foot of a list.
const SKILL_SIZE: (f64, f64) = (240.0, 40.0);
/// The heading of a list of skills, and each of its rows.
pub const SKILL_HEADER: f64 = 34.0;
pub const SKILL_ROW: f64 = 30.0;
const SKILL_FOOT: f64 = 6.0;

/// A titled region of a canvas. What is in it follows from position and is
/// never stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasArea {
    pub rect: Rect,
    pub title: String,
    /// The worktree palette color a person picked, on any kind of item.
    pub color: Option<String>,
    /// New panels created inside start in this worktree. It may be gone.
    pub worktree: Option<WorktreeId>,
    /// Creation index among the areas of its canvas, from
    /// `Canvas::next_area_creation`. Of two alike the newer one is on top;
    /// ties order by area ID.
    #[serde(default)]
    pub creation: u64,
}

/// A short text on a canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasNote {
    pub rect: Rect,
    pub text: String,
    pub color: Option<String>,
    /// Who wrote it: a person's device name or an agent's panel title.
    pub author: Option<String>,
}

/// A skill on a canvas, or a list of them, for the agents it is connected to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasSkill {
    /// Its size follows the number of names; the document keeps it so.
    pub rect: Rect,
    /// Each skill's folder name, in the order shown: at least one, none twice.
    pub names: Vec<String>,
    pub color: Option<String>,
}

/// One item with its ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum CanvasItem {
    Area {
        id: AreaId,
        area: CanvasArea,
    },
    Note {
        id: NoteId,
        note: CanvasNote,
    },
    Skill {
        id: CanvasSkillId,
        skill: CanvasSkill,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum CanvasItemId {
    Area { id: AreaId },
    Note { id: NoteId },
    Skill { id: CanvasSkillId },
}

/// Changes to one item. A field that is absent stays; `null` clears an
/// optional one. Who wrote a note never changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum CanvasItemPatch {
    Area {
        id: AreaId,
        patch: AreaPatch,
    },
    Note {
        id: NoteId,
        patch: NotePatch,
    },
    Skill {
        id: CanvasSkillId,
        patch: SkillPatch,
    },
}

/// Tells a field set to `null` from an absent one.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

macro_rules! patch {
    ($name:ident of $item:ident { $($field:ident: $type:ty),+ $(,)? }) => {
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            $(
                #[serde(
                    default,
                    deserialize_with = "present",
                    skip_serializing_if = "Option::is_none"
                )]
                pub $field: Option<$type>,
            )+
        }

        impl $name {
            fn is_empty(&self) -> bool {
                true $(&& self.$field.is_none())+
            }

            /// The fields of `next` that `item` holds otherwise.
            fn between(item: &$item, next: &$item) -> Self {
                Self {
                    $($field: (item.$field != next.$field).then(|| next.$field.clone()),)+
                }
            }

            /// Writes each field, given `expected` only where the item still
            /// holds what that says.
            fn write(&self, item: &mut $item, expected: Option<&Self>) {
                $(
                    if let Some(value) = &self.$field
                        && expected.is_none_or(|old| old.$field.as_ref() == Some(&item.$field))
                    {
                        item.$field = value.clone();
                    }
                )+
            }
        }
    };
}
patch!(AreaPatch of CanvasArea {
    rect: Rect,
    title: String,
    color: Option<String>,
    worktree: Option<WorktreeId>,
});
patch!(NotePatch of CanvasNote {
    rect: Rect,
    text: String,
    color: Option<String>,
});
patch!(SkillPatch of CanvasSkill {
    rect: Rect,
    names: Vec<String>,
    color: Option<String>,
});

impl CanvasSkill {
    pub(super) fn settle(&mut self) {
        (self.rect.width, self.rect.height) = SKILL_SIZE;
        if self.names.len() > 1 {
            self.rect.height = SKILL_HEADER + self.names.len() as f64 * SKILL_ROW + SKILL_FOOT;
        }
    }
}

impl CanvasItem {
    pub fn id(&self) -> CanvasItemId {
        match self {
            Self::Area { id, .. } => CanvasItemId::Area { id: id.clone() },
            Self::Note { id, .. } => CanvasItemId::Note { id: id.clone() },
            Self::Skill { id, .. } => CanvasItemId::Skill { id: id.clone() },
        }
    }

    pub fn rect(&self) -> Rect {
        match self {
            Self::Area { area, .. } => area.rect,
            Self::Note { note, .. } => note.rect,
            Self::Skill { skill, .. } => skill.rect,
        }
    }
}

impl CanvasItemPatch {
    pub fn id(&self) -> CanvasItemId {
        match self {
            Self::Area { id, .. } => CanvasItemId::Area { id: id.clone() },
            Self::Note { id, .. } => CanvasItemId::Note { id: id.clone() },
            Self::Skill { id, .. } => CanvasItemId::Skill { id: id.clone() },
        }
    }

    /// The fields that make `item` into `next`; `None` when nothing a patch
    /// can write differs.
    pub fn between(item: &CanvasItem, next: &CanvasItem) -> Option<Self> {
        match (item, next) {
            (CanvasItem::Area { id, area }, CanvasItem::Area { area: next, .. }) => {
                let patch = AreaPatch::between(area, next);
                (!patch.is_empty()).then(|| Self::Area {
                    id: id.clone(),
                    patch,
                })
            }
            (CanvasItem::Note { id, note }, CanvasItem::Note { note: next, .. }) => {
                let patch = NotePatch::between(note, next);
                (!patch.is_empty()).then(|| Self::Note {
                    id: id.clone(),
                    patch,
                })
            }
            (CanvasItem::Skill { id, skill }, CanvasItem::Skill { skill: next, .. }) => {
                let patch = SkillPatch::between(skill, next);
                (!patch.is_empty()).then(|| Self::Skill {
                    id: id.clone(),
                    patch,
                })
            }
            _ => None,
        }
    }
}

impl Canvas {
    /// The creation index for the next area on this canvas.
    pub fn next_area_creation(&self) -> u64 {
        let newest = self.areas.values().map(|area| area.creation).max();
        newest.map_or(1, |newest| newest + 1)
    }

    /// Whether nothing is on the canvas, neither a node nor an item.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.items().next().is_none()
    }

    /// Every item, kind by kind.
    pub fn items(&self) -> impl Iterator<Item = CanvasItem> {
        let areas = self.areas.iter().map(|(id, area)| CanvasItem::Area {
            id: id.clone(),
            area: area.clone(),
        });
        let notes = self.notes.iter().map(|(id, note)| CanvasItem::Note {
            id: id.clone(),
            note: note.clone(),
        });
        let skills = self.skills.iter().map(|(id, skill)| CanvasItem::Skill {
            id: id.clone(),
            skill: skill.clone(),
        });
        areas.chain(notes).chain(skills)
    }

    pub fn item(&self, id: &CanvasItemId) -> Option<CanvasItem> {
        Some(match id {
            CanvasItemId::Area { id } => CanvasItem::Area {
                id: id.clone(),
                area: self.areas.get(id)?.clone(),
            },
            CanvasItemId::Note { id } => CanvasItem::Note {
                id: id.clone(),
                note: self.notes.get(id)?.clone(),
            },
            CanvasItemId::Skill { id } => CanvasItem::Skill {
                id: id.clone(),
                skill: self.skills.get(id)?.clone(),
            },
        })
    }

    pub fn has_item(&self, id: &CanvasItemId) -> bool {
        match id {
            CanvasItemId::Area { id } => self.areas.contains_key(id),
            CanvasItemId::Note { id } => self.notes.contains_key(id),
            CanvasItemId::Skill { id } => self.skills.contains_key(id),
        }
    }

    fn put(&mut self, item: CanvasItem) {
        match item {
            CanvasItem::Area { id, area } => {
                self.areas.insert(id, area);
            }
            CanvasItem::Note { id, note } => {
                self.notes.insert(id, note);
            }
            CanvasItem::Skill { id, mut skill } => {
                skill.settle();
                self.skills.insert(id, skill);
            }
        }
    }

    fn take(&mut self, id: &CanvasItemId) -> bool {
        match id {
            CanvasItemId::Area { id } => self.areas.remove(id).is_some(),
            CanvasItemId::Note { id } => self.notes.remove(id).is_some(),
            CanvasItemId::Skill { id } => self.skills.remove(id).is_some(),
        }
    }

    /// Writes the fields of `patch`; false when the canvas lacks the item.
    /// Two patches of different kinds share no field.
    fn patch(&mut self, patch: &CanvasItemPatch, expected: Option<&CanvasItemPatch>) -> bool {
        match patch {
            CanvasItemPatch::Area { id, patch } => {
                let expected = match expected {
                    None => None,
                    Some(CanvasItemPatch::Area { patch, .. }) => Some(patch),
                    Some(_) => return false,
                };
                let Some(area) = self.areas.get_mut(id) else {
                    return false;
                };
                patch.write(area, expected);
            }
            CanvasItemPatch::Note { id, patch } => {
                let expected = match expected {
                    None => None,
                    Some(CanvasItemPatch::Note { patch, .. }) => Some(patch),
                    Some(_) => return false,
                };
                let Some(note) = self.notes.get_mut(id) else {
                    return false;
                };
                patch.write(note, expected);
            }
            CanvasItemPatch::Skill { id, patch } => {
                let expected = match expected {
                    None => None,
                    Some(CanvasItemPatch::Skill { patch, .. }) => Some(patch),
                    Some(_) => return false,
                };
                let Some(skill) = self.skills.get_mut(id) else {
                    return false;
                };
                patch.write(skill, expected);
                skill.settle();
            }
        }
        true
    }
}

fn invalid(reason: &'static str) -> DocumentError {
    DocumentError::InvalidOperation(reason)
}

fn gone(reason: &'static str) -> DocumentError {
    DocumentError::Gone(reason)
}

impl Document {
    /// Whether any canvas holds the item.
    pub fn has_item(&self, id: &CanvasItemId) -> bool {
        self.canvases.values().any(|canvas| canvas.has_item(id))
    }

    fn canvas_mut(&mut self, canvas: &CanvasId) -> Result<&mut Canvas, DocumentError> {
        let canvas = self.canvases.get_mut(canvas);
        canvas.ok_or(gone("canvas does not exist"))
    }

    pub(super) fn add_item(
        &mut self,
        canvas: &CanvasId,
        item: &CanvasItem,
    ) -> Result<(), DocumentError> {
        let used = self.has_item(&item.id());
        let canvas = self.canvas_mut(canvas)?;
        if used {
            return Err(invalid("canvas item ID already exists"));
        }
        canvas.put(item.clone());
        Ok(())
    }

    pub(super) fn update_item(
        &mut self,
        canvas: &CanvasId,
        patch: &CanvasItemPatch,
    ) -> Result<(), DocumentError> {
        let changed = self.canvas_mut(canvas)?.patch(patch, None);
        changed
            .then_some(())
            .ok_or(gone("canvas item does not exist"))
    }

    pub(super) fn remove_item(
        &mut self,
        canvas: &CanvasId,
        id: &CanvasItemId,
    ) -> Result<(), DocumentError> {
        if !self.canvas_mut(canvas)?.take(id) {
            return Err(gone("canvas item does not exist"));
        }
        self.keep_live_relations();
        Ok(())
    }

    /// Removes an item that still equals `expected`, or puts a removed one
    /// back with the relations that went with it.
    pub(super) fn compare_item(
        &mut self,
        canvas: &CanvasId,
        expected: Option<&CanvasItem>,
        replacement: Option<&CanvasItem>,
        relations: &BTreeMap<RelationId, Relation>,
    ) -> Result<(), DocumentError> {
        match (expected, replacement) {
            (Some(expected), None) => {
                let id = expected.id();
                let current = self
                    .canvases
                    .get(canvas)
                    .and_then(|canvas| canvas.item(&id));
                if current.as_ref() == Some(expected) {
                    self.remove_item(canvas, &id)?;
                }
            }
            (None, Some(item)) => {
                if self.canvases.contains_key(canvas) && !self.has_item(&item.id()) {
                    self.add_item(canvas, item)?;
                    self.restore_relations(relations);
                }
            }
            _ => return Err(invalid("a conditional item edit adds or removes one item")),
        }
        Ok(())
    }

    /// Writes each field of `replacement` that the item still holds as
    /// `expected` says; does nothing once the item is gone.
    pub(super) fn compare_item_fields(
        &mut self,
        canvas: &CanvasId,
        expected: &CanvasItemPatch,
        replacement: &CanvasItemPatch,
    ) {
        if let Some(canvas) = self.canvases.get_mut(canvas)
            && expected.id() == replacement.id()
        {
            canvas.patch(replacement, Some(expected));
        }
    }

    pub(super) fn validate_items(&self) -> Result<(), DocumentError> {
        let invalid = DocumentError::InvalidDocument;
        let name = |name: &str| name.chars().count() <= MAX_ITEM_NAME;
        let color = |color: &Option<String>| {
            let length = color.as_ref().map(|color| color.chars().count());
            length.is_none_or(|length| (1..=MAX_ITEM_COLOR).contains(&length))
        };
        let mut ids = BTreeSet::new();
        for item in self.canvases.values().flat_map(Canvas::items) {
            if !ids.insert(item.id()) {
                return Err(invalid("duplicate canvas item"));
            }
            let valid = match &item {
                CanvasItem::Area { area, .. } => name(&area.title) && color(&area.color),
                CanvasItem::Note { note, .. } => {
                    note.text.chars().count() <= MAX_NOTE_TEXT
                        && color(&note.color)
                        && note.author.as_deref().is_none_or(name)
                }
                CanvasItem::Skill { skill, .. } => {
                    let names: BTreeSet<_> = skill.names.iter().collect();
                    !names.is_empty()
                        && names.len() == skill.names.len()
                        && names.iter().all(|skill| !skill.is_empty() && name(skill))
                        && color(&skill.color)
                }
            };
            if !valid || !item.rect().is_valid() {
                return Err(invalid("invalid canvas item"));
            }
        }
        Ok(())
    }
}
