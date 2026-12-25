//! `cate canvas note add|list|edit|remove`, `skill add|list|remove` and `area
//! list`: the items of the canvas a terminal is on.
use super::CallerService;
use cate_model::{
    Batch, Canvas, CanvasId, CanvasItem, CanvasItemId, CanvasItemPatch, CanvasNote, CanvasSkill,
    CanvasSkillId, Document, MAX_ITEM_NAME, NoteId, NotePatch, Operation, PanelId, PanelSize,
    PlacementSubject, Point, Rect, canvas::area_of_rect,
};
use cate_protocol::{RpcError, RpcErrorCode as Code, external_api as api};

use super::panels::{document_error, refused, unavailable};

/// The canvas a caller works on: its panel's, else the only one.
fn caller_canvas<'a>(
    document: &'a Document,
    caller: &PanelId,
) -> Result<(&'a CanvasId, &'a Canvas), RpcError> {
    let shown = document.canvas_node_of(caller).map(|(id, ..)| id);
    if let Some(canvas) = shown.and_then(|id| document.canvases.get_key_value(id)) {
        return Ok(canvas);
    }
    let mut canvases = document.canvases.iter();
    match (canvases.next(), canvases.next()) {
        (Some(canvas), None) => Ok(canvas),
        (Some(_), Some(_)) => Err(refused(
            Code::Conflict,
            "the calling panel is not on a canvas",
        )),
        _ => Err(refused(Code::Conflict, "the workspace has no canvas")),
    }
}

/// The one of `ids` that is `id` or that alone starts with it.
fn named<'a, I: Clone + 'a>(
    ids: impl Iterator<Item = &'a I>,
    text: impl Fn(&I) -> &str,
    what: &str,
    id: &str,
) -> Result<I, RpcError> {
    let mut found = ids.filter(|found| text(found).starts_with(id));
    let first = found
        .next()
        .ok_or_else(|| refused(Code::Gone, format!("{what} {id} is gone")))?;
    // The exact ID sorts before the IDs it is a prefix of.
    if text(first) != id && found.next().is_some() {
        let message = format!("{what} id {id} is ambiguous");
        return Err(refused(Code::Conflict, message));
    }
    Ok(first.clone())
}

fn note_named(canvas: &Canvas, id: &str) -> Result<NoteId, RpcError> {
    named(canvas.notes.keys(), NoteId::as_str, "note", id)
}

fn skill_named(canvas: &Canvas, id: &str) -> Result<CanvasSkillId, RpcError> {
    named(canvas.skills.keys(), CanvasSkillId::as_str, "skill", id)
}

/// An item of the calling panel beside it, with the room a full area makes.
fn add_item(
    document: &Document,
    caller: &PanelId,
    size: Rect,
    item: impl FnOnce(Rect) -> CanvasItem,
) -> Result<Vec<Operation>, RpcError> {
    let (canvas, _) = caller_canvas(document, caller)?;
    let size = PanelSize {
        width: size.width,
        height: size.height,
    };
    let origins = [caller.clone().into()];
    let spot = document.spot_for(canvas, PlacementSubject::Brief, size, &origins);
    let mut operations = document.growth_changes(canvas, &spot.grows);
    operations.push(Operation::AddItem {
        canvas: canvas.clone(),
        item: item(spot.rect),
    });
    Ok(operations)
}

/// A note signed by the calling panel.
fn add_note(
    document: &Document,
    caller: &PanelId,
    id: NoteId,
    text: String,
) -> Result<Vec<Operation>, RpcError> {
    let size = CanvasNote::new_rect(Point { x: 0.0, y: 0.0 });
    let title = document.panels.get(caller).map(|panel| &panel.title);
    let author = title.map(|title| title.chars().take(MAX_ITEM_NAME).collect());
    add_item(document, caller, size, |rect| CanvasItem::Note {
        id,
        note: CanvasNote {
            rect,
            text,
            color: None,
            author,
        },
    })
}

/// A skill of the workspace; `installed` are all it has.
fn add_skill(
    document: &Document,
    caller: &PanelId,
    id: CanvasSkillId,
    name: String,
    installed: &[String],
) -> Result<Vec<Operation>, RpcError> {
    if !installed.contains(&name) {
        let mut message = format!("no skill named {name} in this workspace");
        if !installed.is_empty() {
            message = format!("{message}; it has {}", installed.join(", "));
        }
        return Err(refused(Code::Conflict, message));
    }
    let size = CanvasSkill::new_rect(Point { x: 0.0, y: 0.0 });
    add_item(document, caller, size, |rect| CanvasItem::Skill {
        id,
        skill: CanvasSkill {
            rect,
            names: vec![name],
            color: None,
        },
    })
}

fn skill_rows(document: &Document, caller: &PanelId) -> Result<Vec<api::CanvasSkillRow>, RpcError> {
    let (_, canvas) = caller_canvas(document, caller)?;
    let row = |(id, skill): (&CanvasSkillId, &CanvasSkill)| api::CanvasSkillRow {
        id: id.clone(),
        names: skill.names.clone(),
        area: area_of_rect(&canvas.areas, skill.rect).map(|id| canvas.areas[id].title.clone()),
    };
    Ok(canvas.skills.iter().map(row).collect())
}

fn new_id(kind: &str) -> Result<String, RpcError> {
    let mut nonce = [0; 16];
    cate_foundation::fill_random(&mut nonce).map_err(|_| unavailable(Code::Internal))?;
    Ok(format!("{kind}-{:032x}", u128::from_le_bytes(nonce)))
}

fn note_rows(document: &Document, caller: &PanelId) -> Result<Vec<api::NoteRow>, RpcError> {
    let (_, canvas) = caller_canvas(document, caller)?;
    let row = |(id, note): (&NoteId, &CanvasNote)| api::NoteRow {
        id: id.clone(),
        text: note.text.clone(),
        author: note.author.clone(),
        area: area_of_rect(&canvas.areas, note.rect).map(|id| canvas.areas[id].title.clone()),
    };
    Ok(canvas.notes.iter().map(row).collect())
}

fn area_rows(document: &Document, caller: &PanelId) -> Result<Vec<api::AreaRow>, RpcError> {
    let (_, canvas) = caller_canvas(document, caller)?;
    let here = document.area_of_panel(caller);
    let mut areas: Vec<_> = canvas.areas.iter().collect();
    areas.sort_by_key(|(_, area)| area.creation);
    let row = |(id, area): (&_, &_)| api::AreaRow {
        id: Clone::clone(id),
        title: cate_model::CanvasArea::clone(area).title,
        worktree: document.area_worktree(area).cloned(),
        here: here == Some(id),
    };
    Ok(areas.into_iter().map(row).collect())
}

impl CallerService {
    async fn canvas_caller(&self, command: api::ApiCommand) -> Result<PanelId, RpcError> {
        let state = self.trust.caller_target(&self.token, command).await;
        let state = state.map_err(|_| unavailable(Code::Unauthorized))?;
        Ok(state.cursor.caller.panel)
    }

    pub(super) async fn note_list(&self) -> Result<Vec<api::NoteRow>, RpcError> {
        let caller = self.canvas_caller(api::NOTE_LIST).await?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        note_rows(&snapshot.document, &caller)
    }

    pub(super) async fn area_list(&self) -> Result<Vec<api::AreaRow>, RpcError> {
        let caller = self.canvas_caller(api::AREA_LIST).await?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        area_rows(&snapshot.document, &caller)
    }

    pub(super) async fn add_note(
        &self,
        request: api::NoteAddRequest,
    ) -> Result<api::NoteNamed, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let caller = self.canvas_caller(api::NOTE_ADD).await?;
        let note = NoteId::new(new_id("note")?).map_err(|_| unavailable(Code::Internal))?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        let operations = add_note(&snapshot.document, &caller, note.clone(), request.text)?;
        self.change_canvas(operations).await?;
        Ok(api::NoteNamed { note })
    }

    pub(super) async fn edit_note(
        &self,
        request: api::NoteEditRequest,
    ) -> Result<api::NoteNamed, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let (canvas, note) = self.canvas_note(api::NOTE_EDIT, &request.note).await?;
        let patch = CanvasItemPatch::Note {
            id: note.clone(),
            patch: NotePatch {
                text: Some(request.text),
                ..Default::default()
            },
        };
        let edit = Operation::UpdateItem { canvas, patch };
        self.change_canvas(vec![edit]).await?;
        Ok(api::NoteNamed { note })
    }

    pub(super) async fn remove_note(
        &self,
        request: api::NoteRemoveRequest,
    ) -> Result<api::NoteNamed, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let (canvas, note) = self.canvas_note(api::NOTE_REMOVE, &request.note).await?;
        let remove = Operation::RemoveItem {
            canvas,
            item: CanvasItemId::Note { id: note.clone() },
        };
        self.change_canvas(vec![remove]).await?;
        Ok(api::NoteNamed { note })
    }

    async fn canvas_note(
        &self,
        command: api::ApiCommand,
        id: &str,
    ) -> Result<(CanvasId, NoteId), RpcError> {
        let caller = self.canvas_caller(command).await?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        let (id_of, canvas) = caller_canvas(&snapshot.document, &caller)?;
        Ok((id_of.clone(), note_named(canvas, id)?))
    }

    pub(super) async fn skill_list(&self) -> Result<Vec<api::CanvasSkillRow>, RpcError> {
        let caller = self.canvas_caller(api::SKILL_LIST).await?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        skill_rows(&snapshot.document, &caller)
    }

    pub(super) async fn add_skill(
        &self,
        request: api::CanvasSkillAddRequest,
    ) -> Result<api::CanvasSkillNamed, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let caller = self.canvas_caller(api::SKILL_ADD).await?;
        let id = CanvasSkillId::new(new_id("skill")?);
        let skill = id.map_err(|_| unavailable(Code::Internal))?;
        // One a person or agent made just now is there too.
        self.skills.rescan().await;
        let installed = self.skills.installed_names();
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        let document = &snapshot.document;
        let operations = add_skill(document, &caller, skill.clone(), request.name, &installed)?;
        self.change_canvas(operations).await?;
        Ok(api::CanvasSkillNamed { skill })
    }

    /// Takes the item off the canvas; its skills stay installed.
    pub(super) async fn remove_skill(
        &self,
        request: api::CanvasSkillRemoveRequest,
    ) -> Result<api::CanvasSkillNamed, RpcError> {
        if !request.valid() {
            return Err(unavailable(Code::InvalidRequest));
        }
        let caller = self.canvas_caller(api::SKILL_REMOVE).await?;
        let snapshot = self.document.snapshot().await.map_err(document_error)?;
        let (canvas, held) = caller_canvas(&snapshot.document, &caller)?;
        let skill = skill_named(held, &request.skill)?;
        let remove = Operation::RemoveItem {
            canvas: canvas.clone(),
            item: CanvasItemId::Skill { id: skill.clone() },
        };
        self.change_canvas(vec![remove]).await?;
        Ok(api::CanvasSkillNamed { skill })
    }

    async fn change_canvas(&self, operations: Vec<Operation>) -> Result<(), RpcError> {
        let batch = Batch {
            operations,
            discard: Default::default(),
        };
        let applied = self.document.apply_as_caller(batch).await;
        applied.map(drop).map_err(document_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{
        AreaId, CanvasArea, DockId, NodeId, Panel, PanelKind, Placement, PlacementTarget, WindowId,
    };

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn apply(document: &mut Document, operations: Vec<Operation>) {
        let batch = Batch {
            operations,
            discard: Default::default(),
        };
        document.apply_batch(&batch, |_| Ok(())).unwrap();
    }

    fn panel(id: &str, title: &str, canvas: Option<&str>, at: Option<Rect>) -> Operation {
        Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: Panel {
                kind: canvas.map_or(PanelKind::Terminal, |_| PanelKind::Canvas),
                title: title.into(),
                canvas: canvas.map(|canvas| CanvasId::new(canvas).unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target: match at {
                Some(rect) => PlacementTarget::CanvasNode {
                    canvas: CanvasId::new("c").unwrap(),
                    node: NodeId::new(format!("{id}-node")).unwrap(),
                    stack: DockId::new(format!("{id}-stack")).unwrap(),
                    rect,
                },
                None => PlacementTarget::window(WindowId::main()),
            },
        }
    }

    fn item(item: CanvasItem) -> Operation {
        Operation::AddItem {
            canvas: CanvasId::new("c").unwrap(),
            item,
        }
    }

    fn area(id: &str, title: &str, creation: u64, rect: Rect) -> Operation {
        item(CanvasItem::Area {
            id: AreaId::new(id).unwrap(),
            area: CanvasArea {
                rect,
                title: title.into(),
                color: None,
                worktree: None,
                creation,
            },
        })
    }

    fn note(id: &str, text: &str, rect: Rect) -> Operation {
        item(CanvasItem::Note {
            id: NoteId::new(id).unwrap(),
            note: CanvasNote {
                rect,
                text: text.into(),
                color: None,
                author: None,
            },
        })
    }

    fn world() -> (Document, PanelId) {
        let mut document = Document::default();
        apply(
            &mut document,
            vec![
                panel("cv", "cv", Some("c"), None),
                panel(
                    "agent",
                    "Claude",
                    None,
                    Some(rect(100.0, 100.0, 400.0, 300.0)),
                ),
                panel(
                    "other",
                    "Other",
                    None,
                    Some(rect(5000.0, 100.0, 400.0, 300.0)),
                ),
                area("outer", "Feature", 1, rect(0.0, 0.0, 2000.0, 1000.0)),
                area("inner", "API", 2, rect(50.0, 50.0, 800.0, 600.0)),
                note(
                    "note-outer",
                    "Ship by Friday",
                    rect(1500.0, 500.0, 100.0, 100.0),
                ),
                note("note-far", "Unrelated", rect(9000.0, 500.0, 100.0, 100.0)),
            ],
        );
        (document, PanelId::new("agent").unwrap())
    }

    #[test]
    fn a_note_goes_beside_the_panel_that_signs_it() {
        let (mut document, agent) = world();
        let id = NoteId::new("note-new").unwrap();
        let edits = add_note(&document, &agent, id.clone(), "Use pnpm".into()).unwrap();
        apply(&mut document, edits);
        let canvas = &document.canvases[&CanvasId::new("c").unwrap()];
        let note = &canvas.notes[&id];
        assert_eq!(
            (note.text.as_str(), note.author.as_deref()),
            ("Use pnpm", Some("Claude"))
        );
        let node = canvas.nodes[&NodeId::new("agent-node").unwrap()].rect;
        assert!(
            note.rect.x >= node.x + node.width
                || note.rect.y >= node.y + node.height
                || note.rect.x + note.rect.width <= node.x
                || note.rect.y + note.rect.height <= node.y
        );
        let rows = note_rows(&document, &agent).unwrap();
        assert_eq!(rows.len(), 3);
        let area = |id: &str| {
            let row = rows.iter().find(|row| row.id.as_str() == id);
            row.unwrap().area.clone()
        };
        // The smallest area around it; none outside them all.
        assert_eq!(area("note-new").as_deref(), Some("API"));
        assert_eq!(area("note-outer").as_deref(), Some("Feature"));
        assert_eq!(area("note-far"), None);
    }

    #[test]
    fn only_an_installed_skill_goes_beside_the_panel_and_lists_with_its_area() {
        let (mut document, agent) = world();
        let id = CanvasSkillId::new("skill-1").unwrap();
        let has = ["pdf".to_owned(), "review".to_owned()];
        let add = |document: &Document, name: &str, has: &[String]| {
            add_skill(document, &agent, id.clone(), name.into(), has)
        };
        assert_eq!(
            add(&document, "nope", &has).unwrap_err().message,
            "no skill named nope in this workspace; it has pdf, review"
        );
        assert_eq!(
            add(&document, "nope", &[]).unwrap_err().message,
            "no skill named nope in this workspace"
        );
        let edits = add(&document, "pdf", &has).unwrap();
        apply(&mut document, edits);
        let rows = skill_rows(&document, &agent).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].names, ["pdf"]);
        assert_eq!(rows[0].area.as_deref(), Some("API"));
        let canvas = &document.canvases[&CanvasId::new("c").unwrap()];
        let node = canvas.nodes[&NodeId::new("agent-node").unwrap()].rect;
        assert!(!canvas.skills[&id].rect.overlaps(node));
        assert_eq!(skill_named(canvas, "sk").unwrap(), id);
        let gone = skill_named(canvas, "x").unwrap_err().message;
        assert_eq!(gone, "skill x is gone");
    }

    #[test]
    fn a_note_is_named_by_its_id_or_one_unique_prefix() {
        let (document, _) = world();
        let canvas = &document.canvases[&CanvasId::new("c").unwrap()];
        let named = |id| {
            let named = note_named(canvas, id);
            named
                .map(|id| id.as_str().to_owned())
                .map_err(|e| e.message)
        };
        assert_eq!(named("note-o").unwrap(), "note-outer");
        assert_eq!(named("note-far").unwrap(), "note-far");
        assert_eq!(named("note-").unwrap_err(), "note id note- is ambiguous");
        assert_eq!(named("nope").unwrap_err(), "note nope is gone");
    }

    #[test]
    fn areas_are_listed_oldest_first_and_the_innermost_around_the_caller_is_marked() {
        let (document, agent) = world();
        let rows = area_rows(&document, &agent).unwrap();
        let shown: Vec<_> = rows.iter().map(|r| (r.title.as_str(), r.here)).collect();
        assert_eq!(shown, [("Feature", false), ("API", true)]);
    }

    #[test]
    fn a_caller_off_the_canvas_works_on_the_only_one() {
        let (mut document, _) = world();
        apply(&mut document, vec![panel("docked", "Docked", None, None)]);
        let docked = PanelId::new("docked").unwrap();
        assert!(matches!(
            document.placements().unwrap()[&docked],
            Placement::Window { .. }
        ));
        assert_eq!(area_rows(&document, &docked).unwrap().len(), 2);
        let refusal = |document: &Document| caller_canvas(document, &docked).unwrap_err().message;
        apply(&mut document, vec![panel("cv2", "cv2", Some("c2"), None)]);
        assert_eq!(refusal(&document), "the calling panel is not on a canvas");
        assert_eq!(refusal(&Document::default()), "the workspace has no canvas");
    }
}
