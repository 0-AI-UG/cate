//! The relation graph (architecture 9.7): a relation goes from its source
//! panel (`from`) to its target (`to`). An execution panel's graph follows
//! that direction through other panels and stops at the next execution
//! panel, which it includes. Prompt context, connected editors, the terminal
//! footer and the canvas highlight all use this one walk.

use crate::{BrowserPanelState, Document, FilePath, Panel, PanelId, PanelKind, RelationId};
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
    /// Whether panels of this kind take prompts (a relation graph starts
    /// and stops at them).
    pub fn takes_prompts(self) -> bool {
        self == Self::Terminal
    }
}

/// A panel reached from a source panel by `relation`, with the panels it
/// leads on to. `repeat`: it was reached before, so it is listed again
/// without what it leads to.
#[derive(Debug, Clone, PartialEq)]
pub struct RelationGraphNode {
    pub panel: PanelId,
    pub relation: RelationId,
    pub repeat: bool,
    pub next: Vec<RelationGraphNode>,
}

/// The panels `panel`'s relations point to, in relation order.
pub fn relation_target_ids(document: &Document, panel: &PanelId) -> Vec<PanelId> {
    let mut seen = BTreeSet::new();
    document
        .relations
        .values()
        .filter(|relation| &relation.from == panel && seen.insert(&relation.to))
        .map(|relation| relation.to.clone())
        .collect()
}

/// What `source`'s relations reach, following each relation's direction:
/// depth first, in relation order. The walk passes through every panel and
/// stops at an execution panel: that panel is included, the relations
/// leaving it are its own. A relation back to the source is left out; a
/// panel reached twice is a repeat. Empty when the source takes no prompts,
/// unless `from_any_panel` (what lies downstream of any panel).
pub fn relation_graph(
    document: &Document,
    source: &PanelId,
    from_any_panel: bool,
) -> Vec<RelationGraphNode> {
    let Some(panel) = document.panels.get(source) else {
        return Vec::new();
    };
    if !(from_any_panel || panel.kind.takes_prompts()) {
        return Vec::new();
    }
    let mut seen = BTreeSet::from([source.clone()]);
    walk(document, source, source, &mut seen)
}

fn walk(
    document: &Document,
    source: &PanelId,
    from: &PanelId,
    seen: &mut BTreeSet<PanelId>,
) -> Vec<RelationGraphNode> {
    let mut targets = BTreeSet::new();
    let mut nodes = Vec::new();
    for (id, relation) in &document.relations {
        if &relation.from != from || !targets.insert(relation.to.clone()) {
            continue;
        }
        let Some(panel) = document.panels.get(&relation.to) else {
            continue;
        };
        if &relation.to == source {
            continue;
        }
        if !seen.insert(relation.to.clone()) {
            nodes.push(RelationGraphNode {
                panel: relation.to.clone(),
                relation: id.clone(),
                repeat: true,
                next: Vec::new(),
            });
            continue;
        }
        let next = if panel.kind.takes_prompts() {
            Vec::new()
        } else {
            walk(document, source, &relation.to, seen)
        };
        nodes.push(RelationGraphNode {
            panel: relation.to.clone(),
            relation: id.clone(),
            repeat: false,
            next,
        });
    }
    nodes
}

/// Every panel of a graph once, in walk order.
pub fn relation_graph_panels(graph: &[RelationGraphNode]) -> Vec<PanelId> {
    let mut out = Vec::new();
    fn visit(nodes: &[RelationGraphNode], out: &mut Vec<PanelId>) {
        for node in nodes.iter().filter(|node| !node.repeat) {
            out.push(node.panel.clone());
            visit(&node.next, out);
        }
    }
    visit(graph, &mut out);
    out
}

/// The relations a graph walked, those reaching a repeat included, in walk
/// order.
pub fn relation_graph_relation_ids(graph: &[RelationGraphNode]) -> Vec<RelationId> {
    let mut out = Vec::new();
    fn visit(nodes: &[RelationGraphNode], out: &mut Vec<RelationId>) {
        for node in nodes {
            out.push(node.relation.clone());
            visit(&node.next, out);
        }
    }
    visit(graph, &mut out);
    out
}

/// What a canvas lights up for the selected panels: the panels and
/// relations of each one's graph, walked from any panel.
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
        let graph = relation_graph(document, id, true);
        lit.panels.extend(relation_graph_panels(&graph));
        lit.relations.extend(relation_graph_relation_ids(&graph));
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

const GRAPH_NOTE: &str =
    "Panels connected from your panel. A nested panel is connected from the panel above it.";

/// Told when a connected panel runs agents itself.
const EXECUTION_NOTE: &str = "To work with a connected terminal: cate agent list shows the agents running; prompt one with cate agent send <panel>, start one in an idle terminal with cate agent start --panel <panel> <prompt>.";

fn reaches_execution(document: &Document, nodes: &[RelationGraphNode]) -> bool {
    nodes.iter().any(|node| {
        document
            .panels
            .get(&node.panel)
            .is_some_and(|panel| panel.kind.takes_prompts())
            || reaches_execution(document, &node.next)
    })
}

fn graph_lines(
    document: &Document,
    nodes: &[RelationGraphNode],
    workspace_root: &str,
    depth: usize,
    out: &mut Vec<String>,
) {
    for node in nodes {
        let Some(panel) = document.panels.get(&node.panel) else {
            continue;
        };
        out.push(format!(
            "{}- {}{}",
            "  ".repeat(depth),
            panel_reference(&node.panel, panel, workspace_root),
            if node.repeat { " (listed above)" } else { "" }
        ));
        graph_lines(document, &node.next, workspace_root, depth + 1, out);
    }
}

/// The context `source`'s relation graph makes, whatever its mode: a
/// nested list of panel references. `delivered`: context went before, so an
/// empty graph says that no panels are connected any more. None when there
/// is nothing to say.
pub fn relation_context(
    document: &Document,
    source: &PanelId,
    workspace_root: &str,
    delivered: bool,
) -> Option<String> {
    let mut references = Vec::new();
    let graph = relation_graph(document, source, false);
    graph_lines(document, &graph, workspace_root, 0, &mut references);
    if references.is_empty() && !delivered {
        return None;
    }
    let mut lines = vec!["<cate-connected-panels>".to_owned()];
    if references.is_empty() {
        lines.push("No panels are connected.".into());
    } else {
        lines.push(GRAPH_NOTE.into());
        lines.extend(references);
        if reaches_execution(document, &graph) {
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

/// What a relation context says, apart from where the workspace lies: what
/// the runtime tells a client about the context it last sent.
pub fn relation_context_fingerprint(
    document: &Document,
    source: &PanelId,
    delivered: bool,
) -> Option<u64> {
    // FNV-1a, the same in every build.
    relation_context(document, source, "", delivered).map(|text| {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    })
}

/// Whether `source`'s next prompt takes context, for a client that knows the
/// fingerprint of the last one sent (legacy `contextPending`).
pub fn relation_context_pending(
    document: &Document,
    source: &PanelId,
    delivered: Option<u64>,
) -> bool {
    let Some(panel) = document.panels.get(source) else {
        return false;
    };
    let mode = RelationContextMode::of(panel);
    let next = relation_context_fingerprint(document, source, delivered.is_some());
    mode != RelationContextMode::Off
        && next.is_some()
        && (mode != RelationContextMode::Auto || next != delivered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Relation;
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
                    from: PanelId::new(*from).unwrap(),
                    to: PanelId::new(*to).unwrap(),
                    from_side: None,
                    to_side: None,
                    waypoint: None,
                },
            );
        }
        document
    }

    fn shape(nodes: &[RelationGraphNode]) -> Vec<String> {
        nodes
            .iter()
            .map(|node| {
                let id = node.panel.as_str();
                if node.repeat {
                    format!("{id}*")
                } else if node.next.is_empty() {
                    id.to_owned()
                } else {
                    format!("{id}[{}]", shape(&node.next).join(","))
                }
            })
            .collect()
    }

    fn graph(document: &Document, source: &str, any: bool) -> String {
        shape(&relation_graph(
            document,
            &PanelId::new(source).unwrap(),
            any,
        ))
        .join(",")
    }

    #[test]
    fn lists_the_panels_a_panel_points_to_in_relation_order() {
        let doc = document(
            &["a", "b", "c", "d"],
            &[("a", "b"), ("c", "a"), ("a", "d"), ("b", "c")],
        );
        let targets = relation_target_ids(&doc, &PanelId::new("a").unwrap());
        assert_eq!(
            targets.iter().map(PanelId::as_str).collect::<Vec<_>>(),
            ["b", "d"]
        );
        assert!(relation_target_ids(&doc, &PanelId::new("missing").unwrap()).is_empty());
    }

    #[test]
    fn walks_the_relations_from_an_execution_panel_in_their_direction() {
        let doc = document(
            &["t1", "e1", "b1", "e2", "b2"],
            &[("t1", "e1"), ("e1", "b1"), ("e2", "t1"), ("b2", "e1")],
        );
        assert_eq!(graph(&doc, "t1", false), "e1[b1]");
    }

    #[test]
    fn includes_an_execution_panel_it_reaches_and_stops_there() {
        let doc = document(
            &["t1", "e1", "t2", "b1", "t3", "e2"],
            &[
                ("t1", "e1"),
                ("e1", "t2"),
                ("t2", "b1"),
                ("t1", "t3"),
                ("t3", "e2"),
            ],
        );
        assert_eq!(graph(&doc, "t1", false), "e1[t2],t3");
        assert_eq!(graph(&doc, "t2", false), "b1");
    }

    #[test]
    fn lists_a_panel_reached_twice_once_and_leaves_out_the_source_and_missing_panels() {
        let doc = document(
            &["t1", "e1", "b1"],
            &[
                ("t1", "e1"),
                ("e1", "b1"),
                ("t1", "b1"),
                ("b1", "t1"),
                ("b1", "e1"),
                ("e1", "gone"),
            ],
        );
        let walked = relation_graph(&doc, &PanelId::new("t1").unwrap(), false);
        assert_eq!(shape(&walked).join(","), "e1[b1[e1*]],b1*");
        let panels = relation_graph_panels(&walked);
        assert_eq!(
            panels.iter().map(PanelId::as_str).collect::<Vec<_>>(),
            ["e1", "b1"]
        );
    }

    #[test]
    fn has_no_graph_from_a_panel_that_takes_no_prompts() {
        let doc = document(&["e1", "b1"], &[("e1", "b1")]);
        assert_eq!(graph(&doc, "e1", false), "");
    }

    #[test]
    fn carries_the_relation_each_panel_was_reached_by_those_reaching_a_repeat_included() {
        let doc = document(
            &["t1", "e1", "b1"],
            &[
                ("t1", "e1"),
                ("e1", "b1"),
                ("t1", "b1"),
                ("b1", "t1"),
                ("e1", "gone"),
            ],
        );
        let walked = relation_graph(&doc, &PanelId::new("t1").unwrap(), false);
        let ids = relation_graph_relation_ids(&walked);
        assert_eq!(
            ids.iter().map(RelationId::as_str).collect::<Vec<_>>(),
            ["00-t1-e1", "01-e1-b1", "02-t1-b1"]
        );
    }

    #[test]
    fn walks_from_any_panel_by_the_same_rule_when_asked() {
        let doc = document(
            &["e1", "b1", "t1", "e2", "b2"],
            &[("e1", "b1"), ("b1", "t1"), ("t1", "e2"), ("b2", "e1")],
        );
        assert_eq!(graph(&doc, "e1", true), "b1[t1]");
    }

    #[test]
    fn lights_up_the_selected_panels_graphs_up_to_the_next_execution_panel() {
        let doc = document(
            &["t1", "b1", "e1", "t2", "x1", "e2"],
            &[
                ("t1", "b1"),
                ("b1", "e1"),
                ("e1", "t2"),
                ("t2", "x1"),
                ("e2", "t1"),
            ],
        );
        let lit = relation_highlight(&doc, [&PanelId::new("t1").unwrap()]);
        assert_eq!(
            lit.panels.iter().map(PanelId::as_str).collect::<Vec<_>>(),
            ["b1", "e1", "t2"]
        );
        assert_eq!(
            lit.relations
                .iter()
                .map(RelationId::as_str)
                .collect::<Vec<_>>(),
            ["00-t1-b1", "01-b1-e1", "02-e1-t2"]
        );
        let from_browser = relation_highlight(&doc, [&PanelId::new("b1").unwrap()]);
        assert_eq!(
            from_browser
                .relations
                .iter()
                .map(RelationId::as_str)
                .collect::<Vec<_>>(),
            ["01-b1-e1", "02-e1-t2"]
        );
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
    fn sends_the_graph_up_to_and_including_the_next_terminals() {
        let mut doc = document(
            &["tsource", "browser", "edraft", "tother", "beyond"],
            &[
                ("tsource", "browser"),
                ("browser", "edraft"),
                ("edraft", "tother"),
                ("tother", "beyond"),
                ("edraft", "browser"),
            ],
        );
        doc.panels
            .get_mut(&PanelId::new("browser").unwrap())
            .unwrap()
            .title = "Browser".into();
        let source = PanelId::new("tsource").unwrap();
        assert_eq!(
            relation_context(&doc, &source, "", false).unwrap(),
            [
                "<cate-connected-panels>",
                GRAPH_NOTE,
                "- \"Browser\" (browser, panel browser)",
                "  - \"edraft\" (editor, panel edraft)",
                "    - \"tother\" (terminal, panel tother)",
                "    - \"Browser\" (browser, panel browser) (listed above)",
                EXECUTION_NOTE,
                "</cate-connected-panels>",
            ]
            .join("\n")
        );
    }

    #[test]
    fn sends_nothing_to_a_panel_that_is_only_the_target_of_relations() {
        let doc = document(&["tsource", "tother"], &[("tother", "tsource")]);
        assert_eq!(
            relation_context(&doc, &PanelId::new("tsource").unwrap(), "", false),
            None
        );
        assert!(
            relation_context(&doc, &PanelId::new("tother").unwrap(), "", false)
                .unwrap()
                .contains("(terminal, panel tsource)")
        );
    }

    #[test]
    fn automatic_delivery_skips_an_unchanged_context_and_reports_a_removed_graph() {
        let mut doc = document(&["tsource", "b1"], &[("tsource", "b1")]);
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
        doc.relations = document(&["tsource", "b1"], &[("tsource", "b1")]).relations;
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

    #[test]
    fn a_client_sees_from_the_fingerprint_whether_context_goes_with_the_next_prompt() {
        let mut doc = document(&["tsource", "b1", "b2"], &[("tsource", "b1")]);
        let source = PanelId::new("tsource").unwrap();
        let set_mode = |doc: &mut Document, mode: &str| {
            let panel = doc.panels.get_mut(&source).unwrap();
            panel
                .fields
                .insert(RELATION_CONTEXT_MODE_FIELD.into(), mode.into());
        };
        assert!(relation_context_pending(&doc, &source, None));
        let sent = relation_context_fingerprint(&doc, &source, false);
        assert!(!relation_context_pending(&doc, &source, sent));
        set_mode(&mut doc, "always");
        assert!(relation_context_pending(&doc, &source, sent));
        set_mode(&mut doc, "off");
        assert!(!relation_context_pending(&doc, &source, None));
        set_mode(&mut doc, "auto");
        // An edited graph goes again, and so does one that became empty.
        let edited = document(&["tsource", "b1", "b2"], &[("tsource", "b2")]);
        assert!(relation_context_pending(&edited, &source, sent));
        doc.relations.clear();
        assert!(relation_context_pending(&doc, &source, sent));
        assert!(!relation_context_pending(&doc, &source, None));
    }
}
