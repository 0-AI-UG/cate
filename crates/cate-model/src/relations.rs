//! What flows along relations: a relation goes from the one that gives
//! context (`from`) to the one that gets it (`to`). Prompt context, connected
//! editors, the terminal footer and the canvas highlight all use one walk.

mod prompt;
pub use prompt::{
    ContextItem, ContextNews, Delivered, Gathered, Shown, SkillFile, context_items, shared_editors,
};

use crate::{
    BrowserPanelState, Document, FilePath, Panel, PanelId, PanelKind, RelationEnd, RelationId,
};
use serde_json::Value;
use std::collections::BTreeSet;

/// The record field holding a panel's relation context mode.
pub const RELATION_CONTEXT_MODE_FIELD: &str = "relationContextMode";

/// The user's delivery policy for a panel's relation context. Automatic
/// delivery state lives in the agents runtime and never changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RelationContextMode {
    Auto,
    Once,
    Always,
    Off,
}

impl RelationContextMode {
    /// A panel's mode from its record fields; automatic unless set.
    pub fn of(panel: &Panel) -> Self {
        match panel
            .fields
            .get(RELATION_CONTEXT_MODE_FIELD)
            .and_then(Value::as_str)
        {
            Some("once") => Self::Once,
            Some("always") => Self::Always,
            Some("off") => Self::Off,
            _ => Self::Auto,
        }
    }

    /// The stored field value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Once => "once",
            Self::Always => "always",
            Self::Off => "off",
        }
    }

    /// The mode as every client names it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Once => "Next",
            Self::Always => "Always",
            Self::Off => "Off",
        }
    }
}

impl PanelKind {
    /// Whether panels of this kind take prompts, and so receive context.
    pub fn takes_prompts(self) -> bool {
        self == Self::Terminal
    }
}

/// Against the flow, to what gives context, or along it, to what gets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowDirection {
    In,
    Out,
}

/// A panel, note or skill a walk leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowEnd {
    pub end: RelationEnd,
    /// It has a line of its own to the start, not only one through an area.
    pub direct: bool,
}

/// What a walk along the relations finds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextFlow {
    /// The panels, notes and skills it leads to, each once.
    pub ends: Vec<FlowEnd>,
    /// Every relation walked.
    pub relations: Vec<RelationId>,
}

/// What flows into `start`, or out of it, in relation order. An area's port
/// passes everything on; a panel, note or skill ends the walk, so what
/// reaches an agent is never handed on by it.
pub fn context_flow(
    document: &Document,
    start: &RelationEnd,
    direction: FlowDirection,
) -> ContextFlow {
    fn walk<'a>(
        document: &'a Document,
        [start, at]: [&'a RelationEnd; 2],
        direction: FlowDirection,
        ports: &mut BTreeSet<&'a RelationEnd>,
        flow: &mut ContextFlow,
    ) {
        for (id, relation) in &document.relations {
            let (near, far) = match direction {
                FlowDirection::In => (&relation.to, &relation.from),
                FlowDirection::Out => (&relation.from, &relation.to),
            };
            if near != at || far == start {
                continue;
            }
            flow.relations.push(id.clone());
            let direct = at == start;
            if matches!(far, RelationEnd::Area { .. }) {
                if ports.insert(far) {
                    walk(document, [start, far], direction, ports, flow);
                }
            } else if let Some(known) = flow.ends.iter_mut().find(|known| &known.end == far) {
                known.direct |= direct;
            } else {
                let end = far.clone();
                flow.ends.push(FlowEnd { end, direct });
            }
        }
    }
    let mut flow = ContextFlow::default();
    let mut ports = BTreeSet::from([start]);
    walk(document, [start, start], direction, &mut ports, &mut flow);
    flow
}

/// What one source of a flow gives.
#[derive(Debug, Clone, PartialEq)]
pub enum FlowContent<'a> {
    Panel {
        id: &'a PanelId,
        panel: &'a Panel,
    },
    /// Its text without the blank space around it.
    Note {
        text: &'a str,
        author: Option<&'a str>,
    },
    /// By its folder name.
    Skill(&'a str),
}

/// An end of a flow that has something to give.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowSource<'a> {
    pub end: RelationEnd,
    /// See [`FlowEnd::direct`].
    pub direct: bool,
    pub content: FlowContent<'a>,
    /// Its line brings other sources too: the other skills of a list.
    pub shared: bool,
}

impl FlowSource<'_> {
    /// What lists call it: a panel's title, a note's first line, a skill's
    /// name.
    pub fn name(&self) -> &str {
        match self.content {
            FlowContent::Panel { panel, .. } => &panel.title,
            FlowContent::Note { text, .. } => text.lines().next().unwrap_or(text),
            FlowContent::Skill(name) => name,
        }
    }

    /// One of its own among the sources of a flow, and the same as long as
    /// its end stays. A skill is known by its name wherever it is placed.
    pub fn key(&self) -> String {
        match &self.content {
            FlowContent::Skill(name) => format!("skill {name}"),
            _ => end_key(&self.end),
        }
    }
}

fn end_key(end: &RelationEnd) -> String {
    match end {
        RelationEnd::Panel { id } => format!("panel {}", id.as_str()),
        RelationEnd::Note { id } => format!("note {}", id.as_str()),
        RelationEnd::Skill { id } => format!("skill item {}", id.as_str()),
        RelationEnd::Area { id, port } => format!("area {} {port:?}", id.as_str()),
    }
}

/// What gives context to `panel`, in the order of its relations: nothing that
/// is gone and no empty note. A skill reached more than once is one source,
/// by its own line before one through an area.
pub fn context_sources<'a>(document: &'a Document, panel: &PanelId) -> Vec<FlowSource<'a>> {
    let flow = context_flow(document, &panel.clone().into(), FlowDirection::In);
    let mut given: Vec<FlowSource<'a>> = Vec::new();
    for FlowEnd { end, direct } in &flow.ends {
        let contents = match end {
            RelationEnd::Panel { id } => document
                .panels
                .get_key_value(id)
                .map(|(id, panel)| FlowContent::Panel { id, panel })
                .into_iter()
                .collect(),
            RelationEnd::Note { id } => document
                .find_note(id)
                .map(|(_, note)| (note.text.trim(), note.author.as_deref()))
                .filter(|(text, _)| !text.is_empty())
                .map(|(text, author)| FlowContent::Note { text, author })
                .into_iter()
                .collect(),
            RelationEnd::Skill { id } => {
                let mut canvases = document.canvases.values();
                let skill = canvases.find_map(|canvas| canvas.skills.get(id));
                let names = skill.into_iter().flat_map(|skill| &skill.names);
                names.map(|name| FlowContent::Skill(name)).collect()
            }
            RelationEnd::Area { .. } => Vec::new(),
        };
        given.extend(contents.into_iter().map(|content| FlowSource {
            end: end.clone(),
            direct: *direct,
            content,
            shared: false,
        }));
    }
    let mut sources: Vec<FlowSource<'a>> = Vec::new();
    for (index, source) in given.iter().enumerate() {
        if let FlowContent::Skill(_) = source.content {
            let mut same = given.iter().enumerate();
            let first = same
                .clone()
                .find(|(_, other)| other.content == source.content);
            let own = same.find(|(_, other)| other.content == source.content && other.direct);
            if own.or(first).is_some_and(|(kept, _)| kept != index) {
                continue;
            }
        }
        sources.push(source.clone());
    }
    let ends: Vec<_> = sources.iter().map(|source| source.end.clone()).collect();
    for source in &mut sources {
        source.shared = ends.iter().filter(|end| **end == source.end).count() > 1;
    }
    sources
}

/// The panels whose context flows into `panel`.
pub fn context_panels(document: &Document, panel: &PanelId) -> Vec<PanelId> {
    flow_panels(document, panel, FlowDirection::In)
}

/// The panels the context of `panel` flows to.
pub fn context_receivers(document: &Document, panel: &PanelId) -> Vec<PanelId> {
    flow_panels(document, panel, FlowDirection::Out)
}

fn flow_panels(document: &Document, panel: &PanelId, direction: FlowDirection) -> Vec<PanelId> {
    let flow = context_flow(document, &panel.clone().into(), direction);
    let panels = flow.ends.iter().filter_map(|found| found.end.panel());
    let known = |panel: &&PanelId| document.panels.contains_key(*panel);
    panels.filter(known).cloned().collect()
}

/// What a canvas lights up for what is selected: every line context comes and
/// goes by, and the panels, notes and skills at the far ends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelationHighlight {
    pub ends: BTreeSet<RelationEnd>,
    pub relations: BTreeSet<RelationId>,
}

pub fn relation_highlight(
    document: &Document,
    selected: impl IntoIterator<Item = RelationEnd>,
) -> RelationHighlight {
    let mut lit = RelationHighlight::default();
    for start in selected {
        for direction in [FlowDirection::In, FlowDirection::Out] {
            let flow = context_flow(document, &start, direction);
            lit.ends
                .extend(flow.ends.into_iter().map(|found| found.end));
            lit.relations.extend(flow.relations);
        }
    }
    lit
}

/// What "Connect to" offers for an end: a panel, or a skill on a canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationTarget {
    pub end: RelationEnd,
    pub label: String,
}

/// The panels and skills `end` can be connected to and is not yet, either
/// way. A skill placed more than once is offered once, and not while `end`
/// has it. A Surface is offered nothing: it has no type yet.
pub fn relation_targets(document: &Document, end: &RelationEnd) -> Vec<RelationTarget> {
    let takes_part = |end: &RelationEnd| {
        let kind = end.panel().and_then(|id| document.panels.get(id));
        kind.is_none_or(|panel| panel.kind.takes_part_in_relations())
    };
    let relations = document.relations.values();
    let connected: BTreeSet<_> = relations
        .filter_map(|line| match (&line.from == end, &line.to == end) {
            (true, _) => Some(&line.to),
            (_, true) => Some(&line.from),
            _ => None,
        })
        .collect();
    let free = |other: &RelationEnd| {
        !connected.contains(other)
            && takes_part(other)
            && document.relation_way(end, other).is_some()
    };
    if !takes_part(end) {
        return Vec::new();
    }
    let mut targets = Vec::new();
    for (id, panel) in &document.panels {
        let other = RelationEnd::from(id.clone());
        if free(&other) {
            let named = !panel.title.is_empty();
            let label = if named { &panel.title } else { id.as_str() };
            targets.push(RelationTarget {
                end: other,
                label: label.to_owned(),
            });
        }
    }
    let skills = document.canvases.values().flat_map(|canvas| &canvas.skills);
    let skills = skills.map(|(id, skill)| (RelationEnd::Skill { id: id.clone() }, &skill.names));
    let mut offered: BTreeSet<&String> = skills
        .clone()
        .filter(|(skill, _)| connected.contains(skill))
        .flat_map(|(_, names)| names)
        .collect();
    for (skill, names) in skills {
        if names.iter().all(|name| offered.contains(name)) || !free(&skill) {
            continue;
        }
        offered.extend(names);
        let word = if names.len() > 1 { "Skills" } else { "Skill" };
        targets.push(RelationTarget {
            end: skill,
            label: format!("{word} {}", names.join(", ")),
        });
    }
    targets
}

/// The detail a panel reference carries: an editor's file (under
/// `workspace_root`), a browser's page.
fn reference_detail(panel: &Panel, workspace_root: &str) -> Option<String> {
    match panel.kind {
        PanelKind::Editor => panel.editor_file_path().map(|path| {
            let relative = match &path {
                FilePath::Utf8(path) => path.clone(),
                FilePath::UnixBytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                FilePath::WindowsUtf16(units) => String::from_utf16_lossy(units),
            };
            if workspace_root.is_empty() {
                relative
            } else {
                format!("{}/{relative}", workspace_root.trim_end_matches('/'))
            }
        }),
        PanelKind::Browser => BrowserPanelState::from_panel(panel)
            .ok()
            .and_then(|state| {
                state
                    .tabs
                    .into_iter()
                    .find(|tab| tab.id == state.active_tab)
            })
            .map(|tab| tab.url)
            .filter(|url| url != crate::BROWSER_NEW_TAB_URL),
        _ => None,
    }
}

fn kind_name(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Terminal => "terminal",
        PanelKind::Editor => "editor",
        PanelKind::Browser => "browser",
        PanelKind::Review => "review",
        PanelKind::Surface => "surface",
        PanelKind::Canvas => "canvas",
    }
}

/// A JSON string literal, as legacy `JSON.stringify`.
fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("strings serialize")
}

/// One panel as an agent reads it: `"Title" (kind, panel ID, "detail")`.
/// The same reference can be pasted as terminal input, so control
/// characters JSON leaves raw become spaces.
pub fn panel_reference(id: &PanelId, panel: &Panel, workspace_root: &str) -> String {
    short_reference(id, panel, workspace_root, usize::MAX)
}

/// The same with its title and its detail cut after `longest` characters.
fn short_reference(id: &PanelId, panel: &Panel, workspace_root: &str, longest: usize) -> String {
    let short = |text: &str| match text.char_indices().nth(longest) {
        Some((end, _)) => quoted(&format!("{}\u{2026}", &text[..end])),
        None => quoted(text),
    };
    let detail = reference_detail(panel, workspace_root)
        .map(|detail| format!(", {}", short(&detail)))
        .unwrap_or_default();
    let reference = format!(
        "{} ({}, panel {}{detail})",
        short(&panel.title),
        kind_name(panel.kind),
        id.as_str()
    );
    reference
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn identifies_an_editor_by_title_id_and_file_path_without_terminal_controls() {
        let id = PanelId::new("editor-1").unwrap();
        let panel = Panel {
            kind: PanelKind::Editor,
            title: "Draft\r\n\u{85}".into(),
            canvas: None,
            worktree: None,
            fields: BTreeMap::from([(
                "filePath".into(),
                serde_json::to_value(FilePath::Utf8(".cate/tmp/draft.md".into())).unwrap(),
            )]),
        };
        assert_eq!(
            panel_reference(&id, &panel, "/repo"),
            "\"Draft\\r\\n \" (editor, panel editor-1, \"/repo/.cate/tmp/draft.md\")"
        );
        assert_eq!(
            short_reference(&id, &panel, "/repo", 5),
            "\"Draft\u{2026}\" (editor, panel editor-1, \"/repo\u{2026}\")"
        );
    }
}
