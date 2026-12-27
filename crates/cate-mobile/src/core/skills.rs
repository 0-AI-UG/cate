//! The workspace's skills: the list to pick from, and putting one on a canvas
//! or giving it to an agent. Installing and removing stays on the desktop,
//! except to put back the files of one that is listed.

use super::panel_ops::{Open, nonce};
use cate_model::{
    CanvasId, CanvasItem, CanvasSkill, CanvasSkillId, Operation, PanelId, Point, RelationId,
    relations::{FlowContent, context_sources},
    skills::{SkillState, WorkspaceSkills},
};
use cate_protocol::skill_rpc::{Install, Installed, Rescan};
use serde::Serialize;
use std::{collections::BTreeSet, time::Duration};

/// How long the computer has to say what skills there are.
const ANSWER: Duration = Duration::from_secs(8);

/// `MobileSkills`.
#[derive(Serialize)]
pub(super) struct Skills {
    trusted: bool,
    skills: Vec<Skill>,
}

#[derive(Serialize)]
struct Skill {
    name: String,
    title: String,
    description: String,
    given: bool,
}

impl Open {
    async fn skills(&self) -> Option<WorkspaceSkills> {
        let asked = self.workspace.call::<Installed>(&None);
        tokio::time::timeout(ANSWER, asked).await.ok()?.ok()?.skills
    }

    /// The names of the skills an agent is given, through areas too.
    fn given(&self, panel: &PanelId) -> BTreeSet<String> {
        context_sources(&self.document, panel)
            .into_iter()
            .filter_map(|source| match source.content {
                FlowContent::Skill(name) => Some(name.to_owned()),
                _ => None,
            })
            .collect()
    }

    pub(super) async fn list_skills(&self, panel: Option<&PanelId>) -> Option<Skills> {
        // A person may have put a skill in `.cate/skills/` by hand.
        let _ = self.workspace.call::<Rescan>(&()).await;
        let given = panel.map_or_else(BTreeSet::new, |panel| self.given(panel));
        let known = self.skills().await?;
        let mut skills: Vec<_> = known
            .skills
            .into_iter()
            .map(|skill| Skill {
                given: given.contains(&skill.name),
                name: skill.name,
                title: skill.title,
                description: skill.description,
            })
            .collect();
        skills.sort_by_key(|skill| skill.title.to_lowercase());
        Some(Skills {
            trusted: known.trusted,
            skills,
        })
    }

    /// Readies a skill of the workspace, installing its files again where
    /// they are missing; false when there is none of that name.
    async fn ready(&self, name: &str) -> bool {
        let Some(known) = self.skills().await.filter(|known| known.trusted) else {
            return false;
        };
        let Some(skill) = known.skills.iter().find(|skill| skill.name == name) else {
            return false;
        };
        match skill.state {
            SkillState::Installed | SkillState::Installing => true,
            _ => match skill.to_install() {
                Some(wanted) => self.workspace.call::<Install>(&wanted).await.is_ok(),
                None => false,
            },
        }
    }

    pub(super) async fn add_skill(&self, canvas: CanvasId, name: &str, center: Point) -> bool {
        if !self.ready(name).await || !self.document.canvases.contains_key(&canvas) {
            return false;
        }
        let size = CanvasSkill::new_rect(Point { x: 0.0, y: 0.0 });
        let skill = CanvasSkill {
            rect: CanvasSkill::new_rect(Point {
                x: center.x - size.width / 2.0,
                y: center.y - size.height / 2.0,
            }),
            names: vec![name.to_owned()],
        };
        let Some(id) = new_id() else {
            return false;
        };
        let item = CanvasItem::Skill { id, skill };
        self.submit(vec![Operation::AddItem { canvas, item }]).await
    }

    /// True if the agent has the skill, from now or from before.
    pub(super) async fn give_skill(&self, panel: &PanelId, name: &str) -> bool {
        if !self.ready(name).await {
            return false;
        }
        if self.given(panel).contains(name) {
            return true;
        }
        let Some((canvas, ..)) = self.document.canvas_node_of(panel) else {
            return false;
        };
        let line = nonce().and_then(|nonce| RelationId::new(format!("relation-{nonce:032x}")).ok());
        let Some((id, line)) = new_id().zip(line) else {
            return false;
        };
        let to = panel.clone().into();
        let edit = self.document.give_skill(canvas, id, line, name, to);
        self.submit(edit).await
    }
}

fn new_id() -> Option<CanvasSkillId> {
    CanvasSkillId::new(format!("skill-{:032x}", nonce()?)).ok()
}
