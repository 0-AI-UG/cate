//! Skills on a canvas: the edits that put one there, join two items into a
//! list and take a skill out of one.

use super::*;
use crate::PanelSize;

impl CanvasSkill {
    /// Where a new skill goes: its top left at `point`.
    pub fn new_rect(point: Point) -> Rect {
        let mut skill = Self {
            rect: Rect {
                x: point.x,
                y: point.y,
                width: 0.0,
                height: 0.0,
            },
            names: Vec::new(),
        };
        skill.settle();
        skill.rect
    }
}

impl Document {
    pub fn find_skill(&self, id: &CanvasSkillId) -> Option<(&CanvasId, &CanvasSkill)> {
        self.canvases
            .iter()
            .find_map(|(canvas, held)| Some((canvas, held.skills.get(id)?)))
    }

    /// Every item, on any canvas, that holds the skill `name`.
    pub fn skill_placements(&self, name: &str) -> Vec<(CanvasId, CanvasSkillId)> {
        let items = self.canvases.iter().flat_map(|(canvas, held)| {
            let holds = |skill: &&CanvasSkill| skill.names.iter().any(|held| held == name);
            let holding = held.skills.iter().filter(move |(_, skill)| holds(skill));
            holding.map(|(id, _)| (canvas.clone(), id.clone()))
        });
        items.collect()
    }

    fn set_skill_names(canvas: &CanvasId, id: &CanvasSkillId, names: Vec<String>) -> Operation {
        Operation::UpdateItem {
            canvas: canvas.clone(),
            patch: CanvasItemPatch::Skill {
                id: id.clone(),
                patch: SkillPatch {
                    names: Some(names),
                    ..Default::default()
                },
            },
        }
    }

    /// Adds skills to an item; nothing for those it has.
    pub fn add_skill_names(&self, id: &CanvasSkillId, names: &[String]) -> Option<Operation> {
        let (canvas, into) = self.find_skill(id)?;
        let added = names.iter().filter(|name| !into.names.contains(name));
        let next: Vec<_> = into.names.iter().chain(added).cloned().collect();
        (next.len() > into.names.len()).then(|| Self::set_skill_names(canvas, id, next))
    }

    /// Takes a skill out of an item. The last one takes the item, and its
    /// lines, with it.
    pub fn take_skill_out(&self, id: &CanvasSkillId, name: &str) -> Option<Operation> {
        let (canvas, from) = self.find_skill(id)?;
        let mut names = from.names.clone();
        names.retain(|held| held != name);
        if names.len() == from.names.len() {
            return None;
        }
        Some(if names.is_empty() {
            Operation::RemoveItem {
                canvas: canvas.clone(),
                item: CanvasItemId::Skill { id: id.clone() },
            }
        } else {
            Self::set_skill_names(canvas, id, names)
        })
    }

    /// Gives the skill `name` to an agent or a port: an item of its own
    /// beside it on the canvas, clear of what is there and connected to it,
    /// with the room its areas make.
    pub fn give_skill(
        &self,
        canvas: &CanvasId,
        id: CanvasSkillId,
        line: RelationId,
        name: &str,
        to: RelationEnd,
    ) -> Vec<Operation> {
        let size = CanvasSkill::new_rect(Point { x: 0.0, y: 0.0 });
        let size = PanelSize {
            width: size.width,
            height: size.height,
        };
        let origins = [to.clone()];
        let spot = self.spot_for(canvas, PlacementSubject::Brief, size, &origins);
        let mut edit = self.growth_changes(canvas, &spot.grows);
        edit.push(Operation::AddItem {
            canvas: canvas.clone(),
            item: CanvasItem::Skill {
                id: id.clone(),
                skill: CanvasSkill {
                    rect: spot.rect,
                    names: vec![name.to_owned()],
                },
            },
        });
        edit.push(Operation::AddRelation {
            id: line,
            relation: Relation {
                from: RelationEnd::Skill { id },
                to,
                from_side: None,
                to_side: None,
                waypoint: None,
            },
        });
        edit
    }

    /// Joins the item `id` into the item `into`: one list, which gives its
    /// skills to everything either gave them to.
    pub fn merge_skills(&self, id: &CanvasSkillId, into: &CanvasSkillId) -> Vec<Operation> {
        let (Some((canvas, moved)), Some(_)) = (self.find_skill(id), self.find_skill(into)) else {
            return Vec::new();
        };
        if id == into {
            return Vec::new();
        }
        let [old, from] = [id, into].map(|id| RelationEnd::Skill { id: id.clone() });
        let given = |to: &RelationEnd| {
            let mut relations = self.relations.values();
            relations.any(|relation| relation.from == from && relation.to == *to)
        };
        let mut edits: Vec<_> = self
            .add_skill_names(into, &moved.names)
            .into_iter()
            .collect();
        // Its lines go with it, then come back from the list.
        edits.push(Operation::RemoveItem {
            canvas: canvas.clone(),
            item: CanvasItemId::Skill { id: id.clone() },
        });
        let lines = self.relations.iter();
        edits.extend(
            lines
                .filter(|(_, relation)| relation.from == old && !given(&relation.to))
                .map(|(id, relation)| Operation::AddRelation {
                    id: id.clone(),
                    relation: Relation {
                        from: from.clone(),
                        to: relation.to.clone(),
                        from_side: None,
                        to_side: relation.to_side,
                        waypoint: None,
                    },
                }),
        );
        edits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(canvas: &str, id: &str, names: &[&str], x: f64) -> Operation {
        Operation::AddItem {
            canvas: CanvasId::new(canvas).unwrap(),
            item: CanvasItem::Skill {
                id: self::id(id),
                skill: CanvasSkill {
                    rect: CanvasSkill::new_rect(Point { x, y: 400.0 }),
                    names: names.iter().map(|name| (*name).to_owned()).collect(),
                },
            },
        }
    }

    fn id(id: &str) -> CanvasSkillId {
        CanvasSkillId::new(id).unwrap()
    }

    fn panel(id: &str, canvas: Option<&str>) -> Operation {
        Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: Panel {
                kind: canvas.map_or(PanelKind::Terminal, |_| PanelKind::Canvas),
                title: id.into(),
                canvas: canvas.map(|canvas| CanvasId::new(canvas).unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        }
    }

    fn line(id: &str, from: &str, to: &str) -> Operation {
        Operation::AddRelation {
            id: RelationId::new(id).unwrap(),
            relation: Relation {
                from: RelationEnd::Skill { id: self::id(from) },
                to: PanelId::new(to).unwrap().into(),
                from_side: None,
                to_side: Some(Side::Top),
                waypoint: None,
            },
        }
    }

    fn apply(document: &Document, operations: Vec<Operation>) -> Document {
        let mut next = document.clone();
        let batch = Batch {
            operations,
            discard: Default::default(),
        };
        next.apply_batch(&batch, |_| Ok(())).unwrap();
        next
    }

    fn world() -> Document {
        apply(
            &Document::default(),
            vec![
                panel("cv", Some("c")),
                panel("cv2", Some("d")),
                panel("one", None),
                panel("two", None),
                skill("c", "list", &["pdf", "docx"], 0.0),
                skill("d", "single", &["xlsx", "pdf"], 400.0),
                line("both", "list", "one"),
                line("again", "single", "one"),
                line("own", "single", "two"),
            ],
        )
    }

    fn names(document: &Document, item: &str) -> Vec<String> {
        document.find_skill(&id(item)).unwrap().1.names.clone()
    }

    #[test]
    fn joining_two_items_keeps_each_skill_and_each_line_once() {
        let world = world();
        let merged = apply(&world, world.merge_skills(&id("single"), &id("list")));
        assert_eq!(names(&merged, "list"), ["pdf", "docx", "xlsx"]);
        assert!(merged.find_skill(&id("single")).is_none());
        let from = RelationEnd::Skill { id: id("list") };
        let mut lines: Vec<_> = merged
            .relations
            .iter()
            .map(|(id, relation)| (id.as_str(), relation.from == from, relation.to_side))
            .collect();
        lines.sort_unstable_by_key(|line| line.0);
        assert_eq!(
            lines,
            [
                ("both", true, Some(Side::Top)),
                ("own", true, Some(Side::Top))
            ]
        );
        assert!(world.merge_skills(&id("list"), &id("list")).is_empty());
        assert!(world.merge_skills(&id("list"), &id("gone")).is_empty());
    }

    #[test]
    fn taking_the_last_skill_out_takes_the_item_and_its_lines() {
        let world = world();
        let one = apply(
            &world,
            Vec::from_iter(world.take_skill_out(&id("list"), "pdf")),
        );
        assert_eq!(names(&one, "list"), ["docx"]);
        assert!(one.take_skill_out(&id("list"), "pdf").is_none());
        let none = apply(
            &one,
            Vec::from_iter(one.take_skill_out(&id("list"), "docx")),
        );
        assert!(none.find_skill(&id("list")).is_none());
        assert_eq!(none.relations.len(), 2);
    }

    #[test]
    fn a_skill_is_found_on_every_canvas() {
        let world = world();
        let placed = |name| {
            let placed = world.skill_placements(name).into_iter();
            placed
                .map(|(canvas, id)| format!("{}/{}", canvas.as_str(), id.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(placed("pdf"), ["c/list", "d/single"]);
        assert_eq!(placed("docx"), ["c/list"]);
        assert!(placed("gone").is_empty());
    }
}
