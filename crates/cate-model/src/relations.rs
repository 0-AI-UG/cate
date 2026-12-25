//! What flows along relations: a relation goes from the one that gives
//! context (`from`) to the one that gets it (`to`). Prompt context, connected
//! editors, the terminal footer and the canvas highlight all use one walk.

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

/// What a walk along the relations finds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextFlow {
    /// The panels, notes and skills it leads to, each once.
    pub ends: Vec<RelationEnd>,
    /// Every relation walked.
    pub relations: Vec<RelationId>,
}

impl ContextFlow {
    pub fn panels(&self) -> impl Iterator<Item = &PanelId> {
        self.ends.iter().filter_map(RelationEnd::panel)
    }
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
            if matches!(far, RelationEnd::Area { .. }) {
                if ports.insert(far) {
                    walk(document, [start, far], direction, ports, flow);
                }
            } else if !flow.ends.contains(far) {
                flow.ends.push(far.clone());
            }
        }
    }
    let mut flow = ContextFlow::default();
    let mut ports = BTreeSet::from([start]);
    walk(document, [start, start], direction, &mut ports, &mut flow);
    flow
}

/// The panels whose context flows into `panel`.
pub fn context_panels(document: &Document, panel: &PanelId) -> Vec<PanelId> {
    let flow = context_flow(document, &panel.clone().into(), FlowDirection::In);
    let known = |panel: &&PanelId| document.panels.contains_key(*panel);
    flow.panels().filter(known).cloned().collect()
}

/// What a canvas lights up for the selected panels: every line their context
/// comes and goes by, and the panels at the far ends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelationHighlight {
    pub panels: BTreeSet<PanelId>,
    pub relations: BTreeSet<RelationId>,
}

pub fn relation_highlight<'a>(
    document: &Document,
    selected: impl IntoIterator<Item = &'a PanelId>,
) -> RelationHighlight {
    let mut lit = RelationHighlight::default();
    for id in selected {
        for direction in [FlowDirection::In, FlowDirection::Out] {
            let flow = context_flow(document, &id.clone().into(), direction);
            lit.panels.extend(flow.panels().cloned());
            lit.relations.extend(flow.relations);
        }
    }
    lit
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
    let detail = reference_detail(panel, workspace_root)
        .map(|detail| format!(", {}", quoted(&detail)))
        .unwrap_or_default();
    let reference = format!(
        "{} ({}, panel {}{detail})",
        quoted(&panel.title),
        kind_name(panel.kind),
        id.as_str()
    );
    reference
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

const FLOW_NOTE: &str = "Panels connected to your panel.";

/// Told when a connected panel runs agents itself.
const EXECUTION_NOTE: &str = "To work with a connected terminal: cate agent list shows the agents running; prompt one with cate agent send <panel>, start one in an idle terminal with cate agent start --panel <panel> <prompt>.";

/// The context that flows into `source`, whatever its mode: a list of panel
/// references. `delivered`: context went before, so an empty list says that no
/// panels are connected any more. None when there is nothing to say.
pub fn relation_context(
    document: &Document,
    source: &PanelId,
    workspace_root: &str,
    delivered: bool,
) -> Option<String> {
    let takes_prompts = |id: &PanelId| {
        let panel = document.panels.get(id);
        panel.is_some_and(|panel| panel.kind.takes_prompts())
    };
    let panels = if takes_prompts(source) {
        context_panels(document, source)
    } else {
        Vec::new()
    };
    if panels.is_empty() && !delivered {
        return None;
    }
    let mut lines = vec!["<cate-connected-panels>".to_owned()];
    if panels.is_empty() {
        lines.push("No panels are connected.".into());
    } else {
        lines.push(FLOW_NOTE.into());
        lines.extend(panels.iter().map(|id| {
            let reference = panel_reference(id, &document.panels[id], workspace_root);
            format!("- {reference}")
        }));
        if panels.iter().any(takes_prompts) {
            lines.push(EXECUTION_NOTE.into());
        }
    }
    lines.push("</cate-connected-panels>".into());
    Some(lines.join("\n"))
}

/// The armed context for `source`'s next prompt (legacy `peek`): none when
/// its mode is off, or when automatic delivery already sent this text.
pub fn armed_relation_context(
    document: &Document,
    source: &PanelId,
    workspace_root: &str,
    delivered: Option<&str>,
) -> Option<String> {
    let mode = RelationContextMode::of(document.panels.get(source)?);
    if mode == RelationContextMode::Off {
        return None;
    }
    let text = relation_context(document, source, workspace_root, delivered.is_some())?;
    (mode != RelationContextMode::Auto || delivered != Some(text.as_str())).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AreaPort, Relation};
    use std::collections::BTreeMap;

    // A panel's kind is its id's first letter.
    fn document(ids: &[&str], relations: &[(&str, &str)]) -> Document {
        let mut document = Document::default();
        for id in ids {
            let kind = match &id[..1] {
                "t" => PanelKind::Terminal,
                "b" => PanelKind::Browser,
                "r" => PanelKind::Review,
                _ => PanelKind::Editor,
            };
            document.panels.insert(
                PanelId::new(*id).unwrap(),
                Panel {
                    kind,
                    title: (*id).into(),
                    canvas: None,
                    worktree: None,
                    fields: BTreeMap::new(),
                },
            );
        }
        // Relation IDs sort in the order given, so relation order is kept.
        for (index, (from, to)) in relations.iter().enumerate() {
            document.relations.insert(
                RelationId::new(format!("{index:02}-{from}-{to}")).unwrap(),
                Relation {
                    from: PanelId::new(*from).unwrap().into(),
                    to: PanelId::new(*to).unwrap().into(),
                    from_side: None,
                    to_side: None,
                    waypoint: None,
                },
            );
        }
        document
    }

    fn end(id: &str) -> RelationEnd {
        PanelId::new(id).unwrap().into()
    }

    fn walked(document: &Document, start: &RelationEnd, direction: FlowDirection) -> [String; 2] {
        let flow = context_flow(document, start, direction);
        let ends = flow.ends.iter().map(|end| match end {
            RelationEnd::Panel { id } => id.as_str(),
            RelationEnd::Note { id } => id.as_str(),
            RelationEnd::Skill { id } => id.as_str(),
            RelationEnd::Area { .. } => unreachable!("an area ends no walk"),
        });
        let ends = ends.collect::<Vec<_>>().join(",");
        let relations = flow.relations.iter().map(RelationId::as_str);
        [ends, relations.collect::<Vec<_>>().join(",")]
    }

    #[test]
    fn a_walk_ends_at_the_panels_a_panel_is_connected_to_directly() {
        let doc = document(
            &["t1", "t2", "t3", "e1", "b1"],
            &[
                ("e1", "t1"),
                ("t2", "t1"),
                ("b1", "t2"),
                ("t1", "t3"),
                ("t1", "t2"),
                ("gone", "t1"),
            ],
        );
        let t1 = end("t1");
        assert_eq!(
            walked(&doc, &t1, FlowDirection::In),
            ["e1,t2,gone", "00-e1-t1,01-t2-t1,05-gone-t1"]
        );
        assert_eq!(
            walked(&doc, &t1, FlowDirection::Out),
            ["t3,t2", "03-t1-t3,04-t1-t2"]
        );
        let panels = context_panels(&doc, &PanelId::new("t1").unwrap());
        let panels: Vec<_> = panels.iter().map(PanelId::as_str).collect();
        assert_eq!(panels, ["e1", "t2"], "a panel that is gone gives nothing");
    }

    #[test]
    fn an_area_passes_on_what_flows_into_it_once() {
        let port = |name: &str, port| RelationEnd::Area {
            id: crate::AreaId::new(name).unwrap(),
            port,
        };
        let (into, out_of) = (port("area", AreaPort::In), port("area", AreaPort::Out));
        let nested = port("nested", AreaPort::Out);
        let note = RelationEnd::Note {
            id: crate::NoteId::new("note").unwrap(),
        };
        let mut doc = document(&["t1", "t2", "e1"], &[]);
        let lines = [
            (note.clone(), into.clone()),
            (into.clone(), end("t1")),
            (into.clone(), end("t2")),
            (end("t1"), out_of.clone()),
            (nested.clone(), out_of.clone()),
            // Two areas that lead into each other do not loop.
            (out_of.clone(), nested.clone()),
            (out_of.clone(), end("t2")),
        ];
        for (index, (from, to)) in lines.into_iter().enumerate() {
            let relation = Relation {
                from,
                to,
                from_side: None,
                to_side: None,
                waypoint: None,
            };
            let id = RelationId::new(format!("r{index}")).unwrap();
            doc.relations.insert(id, relation);
        }
        assert_eq!(
            walked(&doc, &end("t1"), FlowDirection::In),
            ["note", "r1,r0"]
        );
        assert_eq!(
            walked(&doc, &end("t2"), FlowDirection::In),
            ["note,t1", "r2,r0,r6,r3,r4,r5"]
        );
        assert_eq!(
            walked(&doc, &note, FlowDirection::Out),
            ["t1,t2", "r0,r1,r2"]
        );
    }

    #[test]
    fn lights_up_what_flows_into_and_out_of_the_selected_panels() {
        let doc = document(
            &["t1", "b1", "t2", "e2"],
            &[("b1", "t1"), ("t1", "t2"), ("e2", "t2")],
        );
        let lit = |id: &str| {
            let lit = relation_highlight(&doc, [&PanelId::new(id).unwrap()]);
            let panels = lit.panels.iter().map(PanelId::as_str);
            let relations = lit.relations.iter().map(RelationId::as_str);
            [
                panels.collect::<Vec<_>>().join(","),
                relations.collect::<Vec<_>>().join(","),
            ]
        };
        assert_eq!(lit("t1"), ["b1,t2", "00-b1-t1,01-t1-t2"]);
        assert_eq!(lit("b1"), ["t1", "00-b1-t1"]);
    }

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
    }

    #[test]
    fn a_prompt_names_the_panels_connected_to_its_terminal() {
        let mut doc = document(
            &["tsource", "browser", "tother", "beyond"],
            &[
                ("browser", "tsource"),
                ("tother", "tsource"),
                ("beyond", "tother"),
                ("tsource", "tother"),
            ],
        );
        doc.panels
            .get_mut(&PanelId::new("browser").unwrap())
            .unwrap()
            .title = "Browser".into();
        let context = |id: &str| relation_context(&doc, &PanelId::new(id).unwrap(), "", false);
        assert_eq!(
            context("tsource").unwrap(),
            [
                "<cate-connected-panels>",
                FLOW_NOTE,
                "- \"Browser\" (browser, panel browser)",
                "- \"tother\" (terminal, panel tother)",
                EXECUTION_NOTE,
                "</cate-connected-panels>",
            ]
            .join("\n")
        );
        assert_eq!(context("browser"), None, "it gives context and gets none");
    }

    #[test]
    fn automatic_delivery_skips_an_unchanged_context_and_reports_removed_relations() {
        let mut doc = document(&["tsource", "b1"], &[("b1", "tsource")]);
        let source = PanelId::new("tsource").unwrap();
        let first = armed_relation_context(&doc, &source, "", None).unwrap();
        assert_eq!(
            armed_relation_context(&doc, &source, "", Some(&first)),
            None
        );
        doc.relations.clear();
        assert!(
            armed_relation_context(&doc, &source, "", Some(&first))
                .unwrap()
                .contains("No panels are connected.")
        );
        let panel = doc.panels.get_mut(&source).unwrap();
        panel
            .fields
            .insert(RELATION_CONTEXT_MODE_FIELD.into(), "always".into());
        doc.relations = document(&["tsource", "b1"], &[("b1", "tsource")]).relations;
        assert_eq!(
            armed_relation_context(&doc, &source, "", Some(&first)),
            Some(first.clone())
        );
        let panel = doc.panels.get_mut(&source).unwrap();
        panel
            .fields
            .insert(RELATION_CONTEXT_MODE_FIELD.into(), "off".into());
        assert_eq!(armed_relation_context(&doc, &source, "", None), None);
        assert_eq!(relation_context(&doc, &source, "", false), Some(first));
    }
}
