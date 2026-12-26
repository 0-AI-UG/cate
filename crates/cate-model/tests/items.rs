//! Areas, notes and skills of a canvas, and the relations that end at them.

use cate_model::{
    AreaId, AreaPatch, AreaPort, Batch, CanvasArea, CanvasId, CanvasItem, CanvasItemId,
    CanvasItemPatch, CanvasNote, CanvasSkill, CanvasSkillId, Document, DocumentError, NoteId,
    NotePatch, Operation, Panel, PanelId, PanelKind, PlacementTarget, Rect, Relation, RelationEnd,
    RelationId, SkillPatch, WindowId, WorktreeId,
};
use serde_json::json;

fn canvas(name: &str) -> CanvasId {
    CanvasId::new(name).unwrap()
}
fn rect(x: f64) -> Rect {
    Rect {
        x,
        y: 20.0,
        width: 400.0,
        height: 300.0,
    }
}
fn area(name: &str) -> CanvasItem {
    CanvasItem::Area {
        id: AreaId::new(name).unwrap(),
        area: CanvasArea {
            rect: rect(0.0),
            title: "Review".into(),
            worktree: Some(WorktreeId::new("gone").unwrap()),
            creation: 0,
        },
    }
}
fn note(name: &str) -> CanvasItem {
    CanvasItem::Note {
        id: NoteId::new(name).unwrap(),
        note: CanvasNote {
            rect: rect(10.0),
            text: "Check this".into(),
            author: Some("Mac".into()),
        },
    }
}
fn skill(name: &str, names: &[&str]) -> CanvasItem {
    CanvasItem::Skill {
        id: CanvasSkillId::new(name).unwrap(),
        skill: CanvasSkill {
            rect: rect(30.0),
            names: names.iter().map(|name| (*name).into()).collect(),
        },
    }
}
fn add(item: CanvasItem) -> Operation {
    Operation::AddItem {
        canvas: canvas("canvas"),
        item,
    }
}
fn relate(name: &str, from: RelationEnd, to: RelationEnd) -> Operation {
    Operation::AddRelation {
        id: RelationId::new(name).unwrap(),
        relation: Relation {
            from,
            to,
            from_side: None,
            to_side: None,
            waypoint: None,
        },
    }
}
fn port(port: AreaPort) -> RelationEnd {
    RelationEnd::Area {
        id: AreaId::new("area").unwrap(),
        port,
    }
}
fn agent() -> RelationEnd {
    PanelId::new("agent").unwrap().into()
}
fn note_end() -> RelationEnd {
    RelationEnd::Note {
        id: NoteId::new("note").unwrap(),
    }
}
fn skill_end() -> RelationEnd {
    RelationEnd::Skill {
        id: CanvasSkillId::new("skill").unwrap(),
    }
}
fn edit(document: &mut Document, operations: Vec<Operation>) -> Result<(), DocumentError> {
    let batch = Batch {
        operations,
        discard: Default::default(),
    };
    document.apply_batch(&batch, |_| Ok(())).map(|_| ())
}
fn create(name: &str, kind: PanelKind) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(name).unwrap(),
        panel: Panel {
            kind,
            title: name.into(),
            canvas: (kind == PanelKind::Canvas).then(|| canvas(name)),
            worktree: None,
            fields: Default::default(),
        },
        target: PlacementTarget::window(WindowId::main()),
    }
}

/// Two canvases, an agent, and one item of each kind on the first.
fn board() -> Document {
    let mut document = Document::default();
    let operations = vec![
        create("canvas", PanelKind::Canvas),
        create("other", PanelKind::Canvas),
        create("agent", PanelKind::Terminal),
        add(area("area")),
        add(note("note")),
        add(skill("skill", &["tidy"])),
    ];
    edit(&mut document, operations).unwrap();
    document
}

#[test]
fn a_canvas_keeps_areas_notes_and_skills_through_its_stored_form() {
    let mut document = board();
    let operations = vec![
        relate("into", note_end(), port(AreaPort::In)),
        relate("through", port(AreaPort::In), agent()),
        relate("back", agent(), port(AreaPort::Out)),
        relate("skill", skill_end(), agent()),
    ];
    edit(&mut document, operations).unwrap();
    let stored = serde_json::to_value(&document).unwrap();
    assert_eq!(
        stored["relations"]["back"]["to"],
        json!({"kind": "area", "id": "area", "port": "out"})
    );
    assert_eq!(
        serde_json::from_value::<Document>(stored).unwrap(),
        document
    );
    let shown = &document.canvases[&canvas("canvas")];
    assert_eq!(shown.items().count(), 3);
    assert!(!shown.is_empty());
    assert!(document.canvases[&canvas("other")].is_empty());
}

#[test]
fn a_patch_changes_only_its_fields_and_null_clears_one() {
    let mut document = board();
    let patch = |value| Operation::UpdateItem {
        canvas: canvas("canvas"),
        patch: serde_json::from_value(value).unwrap(),
    };
    let operations = vec![
        patch(json!({"kind": "note", "id": "note", "patch": {"text": "Read this"}})),
        patch(json!({"kind": "area", "id": "area", "patch": {"title": "Done"}})),
    ];
    edit(&mut document, operations).unwrap();
    let shown = &document.canvases[&canvas("canvas")];
    let note = &shown.notes[&NoteId::new("note").unwrap()];
    assert_eq!(note.text, "Read this");
    let area = &shown.areas[&AreaId::new("area").unwrap()];
    assert_eq!(area.title, "Done");
    assert!(area.worktree.is_some(), "an absent field stays");
    let unbind = json!({"kind": "area", "id": "area", "patch": {"worktree": null}});
    edit(&mut document, vec![patch(unbind)]).unwrap();
    let area = &document.canvases[&canvas("canvas")].areas[&AreaId::new("area").unwrap()];
    assert_eq!(area.worktree, None);
    let color = json!({"kind": "note", "id": "note", "patch": {"color": "blue"}});
    assert!(serde_json::from_value::<CanvasItemPatch>(color).is_err());

    let author = json!({"kind": "note", "id": "note", "patch": {"author": "Someone else"}});
    assert!(serde_json::from_value::<CanvasItemPatch>(author).is_err());
}

#[test]
fn the_size_of_a_skill_item_follows_how_many_skills_it_lists() {
    let mut document = board();
    let size = |document: &Document| {
        let skills = &document.canvases[&canvas("canvas")].skills;
        let rect = skills[&CanvasSkillId::new("skill").unwrap()].rect;
        assert_eq!((rect.x, rect.y), (30.0, 20.0));
        (rect.width, rect.height)
    };
    assert_eq!(size(&document), (240.0, 40.0));
    let patch = CanvasItemPatch::Skill {
        id: CanvasSkillId::new("skill").unwrap(),
        patch: SkillPatch {
            names: Some(vec!["tidy".into(), "ship".into(), "plan".into()]),
            ..Default::default()
        },
    };
    let update = Operation::UpdateItem {
        canvas: canvas("canvas"),
        patch,
    };
    edit(&mut document, vec![update]).unwrap();
    assert_eq!(size(&document), (240.0, 130.0));
}

#[test]
fn items_outside_their_limits_are_refused() {
    let document = board();
    let with_note = |change: &dyn Fn(&mut CanvasNote)| {
        let CanvasItem::Note { id, mut note } = note("new") else {
            unreachable!()
        };
        change(&mut note);
        CanvasItem::Note { id, note }
    };
    let with_area = |change: &dyn Fn(&mut CanvasArea)| {
        let CanvasItem::Area { id, mut area } = area("new") else {
            unreachable!()
        };
        change(&mut area);
        CanvasItem::Area { id, area }
    };
    // The longest that is kept, counted in characters.
    let fits = [
        with_note(&|note| note.text = "ä".repeat(20_000)),
        with_note(&|note| note.author = Some("ä".repeat(200))),
        with_area(&|area| area.title = "ä".repeat(200)),
    ];
    for item in fits {
        edit(&mut document.clone(), vec![add(item)]).unwrap();
    }
    let long = "x".repeat(201);
    let refused = [
        with_note(&|note| note.text = "x".repeat(20_001)),
        with_note(&|note| note.author = Some("x".repeat(201))),
        with_note(&|note| note.rect.width = 0.0),
        with_area(&|area| area.title = "x".repeat(201)),
        skill("new", &[]),
        skill("new", &["tidy", "tidy"]),
        skill("new", &[""]),
        skill("new", &[&long]),
        // An ID names one item, on whichever canvas it is.
        note("note"),
    ];
    for item in refused {
        let mut edited = document.clone();
        let add = Operation::AddItem {
            canvas: canvas("other"),
            item: item.clone(),
        };
        let error = edit(&mut edited, vec![add]).expect_err(&format!("{item:?}"));
        assert!(!matches!(error, DocumentError::Gone(_)), "{error:?}");
        assert_eq!(edited, document);
    }
}

#[test]
fn an_edit_of_an_item_that_is_not_there_says_it_is_gone() {
    let document = board();
    let patch = CanvasItemPatch::Note {
        id: NoteId::new("missing").unwrap(),
        patch: NotePatch::default(),
    };
    let edits = [
        Operation::AddItem {
            canvas: canvas("missing"),
            item: note("new"),
        },
        Operation::UpdateItem {
            canvas: canvas("canvas"),
            patch,
        },
        // The item is on another canvas.
        Operation::RemoveItem {
            canvas: canvas("other"),
            item: note("note").id(),
        },
        relate(
            "missing",
            RelationEnd::Note {
                id: NoteId::new("missing").unwrap(),
            },
            agent(),
        ),
    ];
    for operation in edits {
        let mut edited = document.clone();
        let error = edit(&mut edited, vec![operation]).unwrap_err();
        assert!(matches!(error, DocumentError::Gone(_)), "{error:?}");
        assert_eq!(edited, document);
    }
}

#[test]
fn nothing_flows_into_a_note_or_a_skill_or_from_an_area_to_itself() {
    let document = board();
    let refused = [
        (agent(), note_end()),
        (note_end(), skill_end()),
        (port(AreaPort::In), port(AreaPort::Out)),
        (agent(), agent()),
    ];
    for (from, to) in refused {
        assert!(!document.may_relate(&from, &to));
        let mut edited = document.clone();
        let line = relate("line", from.clone(), to.clone());
        assert!(edit(&mut edited, vec![line]).is_err(), "{from:?} to {to:?}");
        assert_eq!(edited, document);
    }
}

#[test]
fn a_removed_item_takes_its_relations_and_comes_back_with_them() {
    let mut document = board();
    let operations = vec![
        relate("into", note_end(), port(AreaPort::In)),
        relate("through", port(AreaPort::In), agent()),
        relate("skill", skill_end(), agent()),
    ];
    edit(&mut document, operations).unwrap();
    let before = document.clone();
    let item = area("area");
    let remove = Operation::RemoveItem {
        canvas: canvas("canvas"),
        item: item.id(),
    };
    edit(&mut document, vec![remove]).unwrap();
    assert_eq!(document.relations.len(), 1);

    let mut relations = before.relations.clone();
    relations.retain(|id, _| !document.relations.contains_key(id));
    let restore = Operation::CompareItem {
        canvas: canvas("canvas"),
        expected: None,
        replacement: Some(Box::new(item)),
        relations,
    };
    let mut without_note = document.clone();
    edit(&mut document, vec![restore.clone()]).unwrap();
    assert_eq!(document, before);

    // What is gone meanwhile stays gone, and so does its line.
    let remove = Operation::RemoveItem {
        canvas: canvas("canvas"),
        item: note("note").id(),
    };
    edit(&mut without_note, vec![remove, restore]).unwrap();
    let left: Vec<_> = without_note
        .relations
        .keys()
        .map(RelationId::as_str)
        .collect();
    assert_eq!(left, ["skill", "through"]);
}

#[test]
fn a_conditional_edit_leaves_what_someone_else_changed() {
    let mut document = board();
    let patch = |title: &str, x: f64| {
        let patch = AreaPatch {
            title: Some(title.into()),
            rect: Some(rect(x)),
            ..Default::default()
        };
        CanvasItemPatch::Area {
            id: AreaId::new("area").unwrap(),
            patch,
        }
    };
    let update = Operation::UpdateItem {
        canvas: canvas("canvas"),
        patch: patch("Mine", 40.0),
    };
    edit(&mut document, vec![update]).unwrap();
    let undo = Operation::CompareItemFields {
        canvas: canvas("canvas"),
        expected: Box::new(patch("Theirs", 40.0)),
        replacement: Box::new(patch("Before", 70.0)),
    };
    let remove = Operation::CompareItem {
        canvas: canvas("canvas"),
        expected: Some(Box::new(area("area"))),
        replacement: None,
        relations: Default::default(),
    };
    edit(&mut document, vec![undo, remove]).unwrap();
    let item = CanvasItemId::Area {
        id: AreaId::new("area").unwrap(),
    };
    let item = document.canvases[&canvas("canvas")].item(&item);
    let Some(CanvasItem::Area { area, .. }) = item else {
        panic!("an area that changed is not removed");
    };
    assert_eq!(area.title, "Mine");
    assert_eq!(area.rect, rect(70.0));
}

#[test]
fn a_canvas_with_an_item_cannot_become_another_panel_and_comes_back_whole() {
    let mut document = board();
    let agent_line = relate("skill", skill_end(), agent());
    edit(&mut document, vec![agent_line]).unwrap();
    let before = document.clone();
    let id = PanelId::new("canvas").unwrap();
    let replace = Operation::ReplacePanel {
        id: id.clone(),
        panel: Panel {
            kind: PanelKind::Surface,
            title: String::new(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
    };
    assert!(edit(&mut document, vec![replace]).is_err());

    edit(&mut document, vec![Operation::RemovePanel { id }]).unwrap();
    assert!(document.relations.is_empty());
    let closure = before.stateless_closure(&document).unwrap();
    let closure = |reopen| Operation::CompareStatelessClosure {
        closure: Box::new(closure.clone()),
        reopen,
    };
    let removed = document.clone();
    edit(&mut document, vec![closure(true)]).unwrap();
    assert_eq!(document, before);
    edit(&mut document, vec![closure(false)]).unwrap();
    assert_eq!(document, removed);
}
