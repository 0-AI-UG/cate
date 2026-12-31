use crate::AgentProvider;
use crate::{
    Axis, Dock, Document, DocumentError, FilePath, Panel, PanelId, PanelKind, Placement, WorktreeId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const TERMINAL_TITLE_OVERRIDE: &str = "titleUserOverridden";
pub const MAX_AGENT_TITLE_CHARS: usize = 120;

/// Empty, "Terminal" or its number: a terminal nobody named.
pub(crate) fn is_default_terminal_title(title: &str) -> bool {
    title.is_empty()
        || title
            .strip_prefix(TERMINAL_DEFINITION.default_title)
            .is_some_and(|rest| {
                rest.is_empty()
                    || rest.strip_prefix(' ').is_some_and(|number| {
                        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    })
            })
}

/// Cate's generic labels, as in legacy: empty, a numbered "Terminal" or an
/// agent's name. A real title wins over an agent's name, these do not.
pub fn is_fallback_title(title: &str) -> bool {
    is_default_terminal_title(title)
        || AgentProvider::ALL
            .into_iter()
            .any(|provider| provider.definition().display_name == title)
}

/// A panel's title, with the open agent's name in place of a generic label
/// (Electron `agentPanelTitle`).
pub fn agent_title(title: &str, agent: Option<AgentProvider>) -> &str {
    match agent {
        Some(provider) if is_fallback_title(title.trim()) => provider.definition().display_name,
        _ => title,
    }
}

pub fn valid_agent_title(title: &str) -> bool {
    !title.trim().is_empty()
        && title.chars().count() <= MAX_AGENT_TITLE_CHARS
        && !title
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelSize {
    pub width: f64,
    pub height: f64,
}
impl PanelSize {
    fn valid(self) -> bool {
        self.width.is_finite() && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }
}
/// Shared immutable declarations. Runtime owners and shell views are registered
/// separately; a definition alone never proves that a resource is implemented.
#[derive(Clone, Copy)]
pub struct PanelDefinition {
    pub kind: PanelKind,
    pub label: &'static str,
    pub default_title: &'static str,
    pub default_size: PanelSize,
    pub minimum_size: PanelSize,
    pub drop_size: PanelSize,
    pub can_live_on_canvas: bool,
    pub placeholder: bool,
    /// Position in every creation menu; `None` for types only code creates.
    pub creation_order: Option<u16>,
    pub validate_fields: fn(&BTreeMap<String, Value>) -> Result<(), DocumentError>,
    /// The legacy icon name a client's icon set resolves.
    pub icon: &'static str,
    /// The panel moves between checkouts through its session; other types
    /// stay in the checkout they started in.
    pub switches_worktree: bool,
    /// Offered as a destination in the command palette.
    pub navigable: bool,
    /// What generic "open" actions create this type for.
    pub opens: &'static [PanelOpen],
    /// Creation menus' title when it is not "New <label>".
    pub creation_title: Option<&'static str>,
    /// A new-panel button on the canvas toolbar.
    pub toolbar: bool,
    /// Created in a checkout: creation menus offer each ready worktree.
    pub in_worktree: bool,
    /// Opening a pull request in its checkout opens one of these.
    pub on_pull_request: bool,
    /// Shared actions the focused panel's view takes before anything else.
    pub claims: &'static [PanelClaim],
}

/// An action that belongs to the focused panel while its type claims it
/// (Electron's `claimsShortcuts`): from a key, the menu bar or the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelClaim {
    SaveFile,
    ToggleFileExplorer,
    ToggleSearch,
    /// Only its key: Rename Panel still runs from a menu or the palette.
    RenamePanel,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

/// A generic "open" action a panel type serves (legacy `PanelOpenKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelOpen {
    File,
    Directory,
    Url,
}

impl PanelDefinition {
    /// The creation menus' title: `creation_title`, else "New <label>".
    pub fn creation_label(&self) -> String {
        self.creation_title
            .map_or_else(|| format!("New {}", self.label), str::to_owned)
    }
}
/// Explicit registry; missing and duplicate types never acquire defaults.
#[derive(Clone)]
pub struct PanelRegistry {
    definitions: BTreeMap<PanelKind, &'static PanelDefinition>,
}
impl PanelDefinition {
    /// Records of this type keep a worktree: types that run in a checkout,
    /// and the placeholder for the type it becomes.
    pub fn holds_worktree(&self) -> bool {
        self.switches_worktree || self.placeholder
    }
}

impl PanelKind {
    pub fn definition(self) -> &'static PanelDefinition {
        match self {
            Self::Terminal => &TERMINAL_DEFINITION,
            Self::Editor => &EDITOR_DEFINITION,
            Self::Browser => &BROWSER_DEFINITION,
            Self::Review => &REVIEW_DEFINITION,
            Self::Canvas => &CANVAS_DEFINITION,
            Self::Surface => &SURFACE_DEFINITION,
        }
    }
}

impl PanelRegistry {
    /// Every panel type Cate has.
    pub fn builtin() -> Self {
        use PanelKind::{Browser, Canvas, Editor, Review, Surface, Terminal};
        let kinds = [Terminal, Editor, Browser, Review, Canvas, Surface];
        Self {
            definitions: kinds.map(|kind| (kind, kind.definition())).into(),
        }
    }

    pub fn new(
        definitions: impl IntoIterator<Item = &'static PanelDefinition>,
    ) -> Result<Self, DocumentError> {
        let mut entries = BTreeMap::new();
        let mut placeholders = 0;
        for definition in definitions {
            let menu_only = definition.creation_title.is_some()
                || definition.toolbar
                || definition.in_worktree
                || definition.on_pull_request;
            if definition.label.is_empty()
                || definition.default_title.is_empty()
                || definition.icon.is_empty()
                || (menu_only && definition.creation_order.is_none())
                || !definition.default_size.valid()
                || !definition.minimum_size.valid()
                || !definition.drop_size.valid()
                || definition.default_size.width < definition.minimum_size.width
                || definition.default_size.height < definition.minimum_size.height
                || definition.drop_size.width < definition.minimum_size.width
                || definition.drop_size.height < definition.minimum_size.height
            {
                return Err(DocumentError::InvalidOperation("invalid panel definition"));
            }
            placeholders += usize::from(definition.placeholder);
            if placeholders > 1 || entries.insert(definition.kind, definition).is_some() {
                return Err(DocumentError::InvalidOperation(
                    "duplicate panel kind or placeholder",
                ));
            }
        }
        Ok(Self {
            definitions: entries,
        })
    }
    pub fn get(&self, kind: PanelKind) -> Option<&'static PanelDefinition> {
        self.definitions.get(&kind).copied()
    }
    pub fn definitions(&self) -> impl Iterator<Item = &'static PanelDefinition> + '_ {
        self.definitions.values().copied()
    }
    /// The types a person can create, in creation order; on a canvas only
    /// those that can live there (legacy `creatableDefinitions`).
    pub fn creatable(&self, on_canvas: bool) -> Vec<&'static PanelDefinition> {
        let mut creatable: Vec<_> = self
            .definitions()
            .filter(|definition| definition.creation_order.is_some())
            .filter(|definition| !on_canvas || definition.can_live_on_canvas)
            .collect();
        creatable.sort_by_key(|definition| definition.creation_order);
        creatable
    }

    /// What Open in Cate starts after checkout, in the declared creation
    /// order. A panel of the same type in this checkout already serves it.
    pub fn missing_pull_request_panels(
        &self,
        document: &Document,
        worktree: &WorktreeId,
    ) -> Vec<&'static PanelDefinition> {
        self.creatable(false)
            .into_iter()
            .filter(|definition| definition.in_worktree && definition.on_pull_request)
            .filter(|definition| {
                !document.panels.values().any(|panel| {
                    panel.kind == definition.kind && panel.worktree.as_ref() == Some(worktree)
                })
            })
            .collect()
    }

    pub fn validate_fields(&self, panel: &Panel) -> Result<(), DocumentError> {
        let definition = self.get(panel.kind).ok_or(DocumentError::InvalidOperation(
            "panel resource guards are not registered",
        ))?;
        (definition.validate_fields)(&panel.fields)
    }
    pub fn validate_document(&self, document: &Document) -> Result<(), DocumentError> {
        document.validate()?;
        let placements = document.placements()?;
        for (id, panel) in &document.panels {
            self.validate_fields(panel)?;
            let definition = self.get(panel.kind).expect("validated definition");
            if !definition.can_live_on_canvas
                && matches!(placements.get(id), Some(Placement::Canvas { .. }))
            {
                return Err(DocumentError::InvalidOperation(
                    "panel definition forbids canvas placement",
                ));
            }
        }
        Ok(())
    }
}
fn no_fields(fields: &BTreeMap<String, Value>) -> Result<(), DocumentError> {
    if fields.is_empty() {
        Ok(())
    } else {
        Err(DocumentError::InvalidOperation(
            "stateless panel declares no fields",
        ))
    }
}
pub static SURFACE_DEFINITION: PanelDefinition = PanelDefinition {
    kind: PanelKind::Surface,
    label: "Open a surface",
    default_title: "Open a surface",
    default_size: PanelSize {
        width: 540.0,
        height: 500.0,
    },
    minimum_size: PanelSize {
        width: 220.0,
        height: 200.0,
    },
    drop_size: PanelSize {
        width: 540.0,
        height: 500.0,
    },
    can_live_on_canvas: true,
    placeholder: true,
    creation_order: None,
    validate_fields: no_fields,
    icon: "plus",
    switches_worktree: false,
    navigable: false,
    opens: &[],
    creation_title: None,
    toolbar: false,
    in_worktree: false,
    on_pull_request: false,
    claims: &[],
};
pub static CANVAS_DEFINITION: PanelDefinition = PanelDefinition {
    kind: PanelKind::Canvas,
    label: "Canvas",
    default_title: "Canvas",
    default_size: PanelSize {
        width: 800.0,
        height: 600.0,
    },
    minimum_size: PanelSize {
        width: 400.0,
        height: 300.0,
    },
    drop_size: PanelSize {
        width: 640.0,
        height: 480.0,
    },
    can_live_on_canvas: false,
    placeholder: false,
    creation_order: Some(3),
    validate_fields: no_fields,
    icon: "grid",
    switches_worktree: false,
    navigable: false,
    opens: &[],
    creation_title: None,
    toolbar: false,
    in_worktree: false,
    on_pull_request: false,
    claims: &[],
};

/// A terminal's relation context policy: `auto` unless explicitly set.
const RELATION_CONTEXT_MODE: &str = "relationContextMode";
const RELATION_CONTEXT_MODES: [&str; 4] = ["auto", "once", "always", "off"];

fn terminal_fields(fields: &BTreeMap<String, Value>) -> Result<(), DocumentError> {
    if fields.iter().all(|(name, value)| match name.as_str() {
        TERMINAL_TITLE_OVERRIDE => value.is_boolean(),
        RELATION_CONTEXT_MODE => value
            .as_str()
            .is_some_and(|mode| RELATION_CONTEXT_MODES.contains(&mode)),
        _ => false,
    }) {
        Ok(())
    } else {
        Err(DocumentError::InvalidOperation(
            "terminal only accepts a boolean title override and a relation context mode",
        ))
    }
}
pub static TERMINAL_DEFINITION: PanelDefinition = PanelDefinition {
    kind: PanelKind::Terminal,
    label: "Terminal",
    default_title: "Terminal",
    default_size: PanelSize {
        width: 640.0,
        height: 400.0,
    },
    minimum_size: PanelSize {
        width: 320.0,
        height: 200.0,
    },
    drop_size: PanelSize {
        width: 520.0,
        height: 340.0,
    },
    can_live_on_canvas: true,
    placeholder: false,
    creation_order: Some(1),
    validate_fields: terminal_fields,
    icon: "terminal",
    switches_worktree: true,
    navigable: true,
    opens: &[PanelOpen::Directory],
    creation_title: None,
    toolbar: true,
    in_worktree: true,
    on_pull_request: true,
    claims: &[],
};

impl Panel {
    /// The file selected by a validated Editor record. Opening it still
    /// requires an explicit operation on an admitted file-service connection.
    pub fn editor_file_path(&self) -> Option<FilePath> {
        if self.kind != PanelKind::Editor {
            return None;
        }
        editor_file_path(&self.fields).ok().flatten()
    }
}

/// Where an Editor's drafts lie in its checkout.
pub const DRAFT_FOLDER: &str = ".cate/tmp";

/// Whether an Editor's file is a draft of its own, `.cate/tmp/<uuid>.md`, and
/// no other file of that folder such as a drop or a screenshot.
pub fn is_editor_draft(path: &FilePath) -> bool {
    let FilePath::Utf8(path) = path else {
        return false;
    };
    let id = path
        .strip_prefix(DRAFT_FOLDER)
        .and_then(|name| name.strip_prefix('/'))
        .and_then(|name| name.strip_suffix(".md"));
    id.is_some_and(|id| {
        id.len() == 36
            && id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    })
}

fn editor_file_path(fields: &BTreeMap<String, Value>) -> Result<Option<FilePath>, DocumentError> {
    if fields.is_empty() {
        return Ok(None);
    }
    // A panel opened for a file starts without the file tree.
    let tree_hidden = fields.get("hideTree");
    if tree_hidden.is_none_or(|hidden| *hidden == Value::Bool(true))
        && fields.len() == 1 + usize::from(tree_hidden.is_some())
        && let Some(value) = fields.get("filePath")
        && let Ok(path) = FilePath::deserialize(value)
        && path.within_limit()
        && path.is_relative_file()
        && !matches!(&path, FilePath::Utf8(path) if path.contains(['\\', ':']))
    {
        return Ok(Some(path));
    }
    Err(DocumentError::InvalidOperation(
        "editor only accepts a workspace-relative file path",
    ))
}

pub static EDITOR_DEFINITION: PanelDefinition = PanelDefinition {
    kind: PanelKind::Editor,
    label: "Files",
    default_title: "Untitled",
    default_size: PanelSize {
        width: 600.0,
        height: 500.0,
    },
    minimum_size: PanelSize {
        width: 300.0,
        height: 250.0,
    },
    drop_size: PanelSize {
        width: 540.0,
        height: 420.0,
    },
    can_live_on_canvas: true,
    placeholder: false,
    creation_order: Some(0),
    validate_fields: |fields| editor_file_path(fields).map(|_| ()),
    icon: "folders",
    switches_worktree: true,
    navigable: true,
    opens: &[PanelOpen::File],
    creation_title: Some("New Files Panel"),
    toolbar: true,
    in_worktree: true,
    on_pull_request: false,
    claims: &[
        PanelClaim::SaveFile,
        PanelClaim::ToggleFileExplorer,
        PanelClaim::ToggleSearch,
    ],
};

pub static BROWSER_DEFINITION: PanelDefinition = PanelDefinition {
    kind: PanelKind::Browser,
    label: "Browser",
    default_title: "Browser",
    default_size: PanelSize {
        width: 640.0,
        height: 500.0,
    },
    minimum_size: PanelSize {
        width: 400.0,
        height: 300.0,
    },
    drop_size: PanelSize {
        width: 540.0,
        height: 420.0,
    },
    can_live_on_canvas: true,
    placeholder: false,
    creation_order: Some(2),
    validate_fields: crate::browser::validate_fields,
    icon: "globe",
    switches_worktree: false,
    navigable: true,
    opens: &[PanelOpen::Url],
    creation_title: None,
    toolbar: true,
    in_worktree: false,
    on_pull_request: false,
    claims: &[
        PanelClaim::RenamePanel,
        PanelClaim::ZoomIn,
        PanelClaim::ZoomOut,
        PanelClaim::ZoomReset,
    ],
};

pub static REVIEW_DEFINITION: PanelDefinition = PanelDefinition {
    kind: PanelKind::Review,
    label: "Review",
    default_title: "Review",
    default_size: PanelSize {
        width: 640.0,
        height: 500.0,
    },
    minimum_size: PanelSize {
        width: 320.0,
        height: 220.0,
    },
    drop_size: PanelSize {
        width: 540.0,
        height: 420.0,
    },
    can_live_on_canvas: true,
    placeholder: false,
    creation_order: Some(4),
    validate_fields: crate::review::validate_fields,
    icon: "git-compare",
    switches_worktree: true,
    navigable: true,
    opens: &[],
    creation_title: None,
    toolbar: true,
    in_worktree: true,
    on_pull_request: false,
    claims: &[],
};

/// What every pane keeps, whatever it shows.
const PANE_MINIMUM: PanelSize = PanelSize {
    width: 320.0,
    height: 220.0,
};
/// A split node's border, both sides together, and the strip it is dragged by.
const NODE_BORDER: f64 = 2.0;
const NODE_GRAB_STRIP: f64 = 22.0;

/// The smallest size of a canvas node showing `dock`. A lone stack shrinks
/// into the frame; split panes keep their minimums inside it.
pub fn node_minimum(panels_by_id: &BTreeMap<PanelId, Panel>, dock: &Dock) -> PanelSize {
    let minimum = layout_minimum(panels_by_id, dock);
    match dock {
        Dock::Stack { .. } => minimum,
        Dock::Split { .. } => PanelSize {
            width: minimum.width + NODE_BORDER,
            height: minimum.height + NODE_BORDER + NODE_GRAB_STRIP,
        },
    }
}

pub(crate) fn layout_minimum(panels_by_id: &BTreeMap<PanelId, Panel>, dock: &Dock) -> PanelSize {
    match dock {
        Dock::Stack { panels, .. } => panels
            .iter()
            .filter_map(|id| panels_by_id.get(id))
            .map(|panel| {
                [
                    &SURFACE_DEFINITION,
                    &TERMINAL_DEFINITION,
                    &EDITOR_DEFINITION,
                    &BROWSER_DEFINITION,
                    &REVIEW_DEFINITION,
                ]
                .into_iter()
                .find(|definition| definition.kind == panel.kind)
                .map_or(PANE_MINIMUM, |definition| definition.minimum_size)
            })
            .fold(PANE_MINIMUM, |a, b| PanelSize {
                width: a.width.max(b.width),
                height: a.height.max(b.height),
            }),
        Dock::Split { axis, children, .. } => {
            let divider = children.len().saturating_sub(1) as f64;
            let separator = match axis {
                Axis::Horizontal => PanelSize {
                    width: divider,
                    height: 0.0,
                },
                Axis::Vertical => PanelSize {
                    width: 0.0,
                    height: divider,
                },
            };
            children
                .iter()
                .map(|child| layout_minimum(panels_by_id, child))
                .fold(separator, |a, b| match axis {
                    Axis::Horizontal => PanelSize {
                        width: a.width + b.width,
                        height: a.height.max(b.height),
                    },
                    Axis::Vertical => PanelSize {
                        width: a.width.max(b.width),
                        height: a.height + b.height,
                    },
                })
        }
    }
}

#[cfg(test)]
mod definition_metadata_tests {
    use super::*;

    /// Legacy `panels/<type>/definition.ts` presentation, flags and creation.
    #[test]
    fn built_in_definitions_declare_the_legacy_metadata() {
        let rows = [
            (&SURFACE_DEFINITION, "plus", false, false, None),
            (&CANVAS_DEFINITION, "grid", false, false, None),
            (
                &TERMINAL_DEFINITION,
                "terminal",
                true,
                true,
                Some(PanelOpen::Directory),
            ),
            (
                &EDITOR_DEFINITION,
                "folders",
                true,
                true,
                Some(PanelOpen::File),
            ),
            (
                &BROWSER_DEFINITION,
                "globe",
                false,
                true,
                Some(PanelOpen::Url),
            ),
            (&REVIEW_DEFINITION, "git-compare", true, true, None),
        ];
        for (definition, icon, switches, navigable, opens) in rows {
            assert_eq!(definition.icon, icon);
            assert_eq!(definition.switches_worktree, switches, "{icon}");
            assert_eq!(definition.navigable, navigable, "{icon}");
            assert_eq!(definition.opens, opens.as_slice(), "{icon}");
        }
        let toolbar: Vec<_> = [
            &EDITOR_DEFINITION,
            &TERMINAL_DEFINITION,
            &BROWSER_DEFINITION,
            &CANVAS_DEFINITION,
            &REVIEW_DEFINITION,
        ]
        .into_iter()
        .filter(|definition| definition.toolbar)
        .map(|definition| definition.kind)
        .collect();
        assert_eq!(
            toolbar,
            [
                PanelKind::Editor,
                PanelKind::Terminal,
                PanelKind::Browser,
                PanelKind::Review
            ]
        );
        assert!(TERMINAL_DEFINITION.in_worktree && TERMINAL_DEFINITION.on_pull_request);
        assert!(EDITOR_DEFINITION.in_worktree && REVIEW_DEFINITION.in_worktree);
        assert!(!BROWSER_DEFINITION.in_worktree && !EDITOR_DEFINITION.on_pull_request);
        assert_eq!(EDITOR_DEFINITION.creation_label(), "New Files Panel");
        assert_eq!(TERMINAL_DEFINITION.creation_label(), "New Terminal");
    }

    #[test]
    fn files_claims_save_and_its_sidebars_and_browser_claims_zoom_and_the_rename_key() {
        use PanelClaim::*;
        assert_eq!(
            EDITOR_DEFINITION.claims,
            [SaveFile, ToggleFileExplorer, ToggleSearch]
        );
        assert_eq!(
            BROWSER_DEFINITION.claims,
            [RenamePanel, ZoomIn, ZoomOut, ZoomReset]
        );
        for definition in [
            &SURFACE_DEFINITION,
            &CANVAS_DEFINITION,
            &TERMINAL_DEFINITION,
            &REVIEW_DEFINITION,
        ] {
            assert!(definition.claims.is_empty(), "{:?}", definition.kind);
        }
    }

    #[test]
    fn pull_request_launches_each_declared_type_not_already_in_that_checkout() {
        static EDITOR_OPENS_FOR_PULL_REQUEST: PanelDefinition = PanelDefinition {
            on_pull_request: true,
            ..EDITOR_DEFINITION
        };
        let registry = PanelRegistry::new([
            &TERMINAL_DEFINITION,
            &EDITOR_OPENS_FOR_PULL_REQUEST,
            &REVIEW_DEFINITION,
        ])
        .unwrap();
        let requested = WorktreeId::new("pull-request-checkout").unwrap();
        let other_checkout = WorktreeId::new("another-checkout").unwrap();
        let mut document = Document::default();
        let terminal = PanelId::new("terminal").unwrap();
        document.panels.insert(
            terminal.clone(),
            Panel {
                kind: PanelKind::Terminal,
                title: "Terminal".into(),
                canvas: None,
                worktree: Some(other_checkout),
                fields: BTreeMap::new(),
            },
        );
        let missing = |document: &Document| {
            registry
                .missing_pull_request_panels(document, &requested)
                .into_iter()
                .map(|definition| definition.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(missing(&document), [PanelKind::Editor, PanelKind::Terminal]);
        document.panels.get_mut(&terminal).unwrap().worktree = Some(requested.clone());
        assert_eq!(missing(&document), [PanelKind::Editor]);
    }

    #[test]
    fn creation_metadata_requires_a_creation_order() {
        static HIDDEN_TOOLBAR: PanelDefinition = PanelDefinition {
            toolbar: true,
            ..SURFACE_DEFINITION
        };
        static NO_ICON: PanelDefinition = PanelDefinition {
            icon: "",
            ..CANVAS_DEFINITION
        };
        assert!(PanelRegistry::new([&HIDDEN_TOOLBAR]).is_err());
        assert!(PanelRegistry::new([&NO_ICON]).is_err());
    }
}

#[cfg(test)]
mod node_minimum_tests {
    use super::*;
    use crate::{Axis, DockId};

    /// Electron "a split node keeps room for both panes, its border and its
    /// grab strip".
    #[test]
    fn a_split_node_keeps_room_for_its_panes_border_and_grab_strip() {
        let id = |id: &str| PanelId::new(id).unwrap();
        let terminal = |name: &str| {
            let panel = Panel {
                kind: PanelKind::Terminal,
                title: String::new(),
                fields: Default::default(),
                canvas: None,
                worktree: None,
            };
            (id(name), panel)
        };
        let panels = BTreeMap::from([terminal("a"), terminal("b")]);
        let stack = |name: &str| Dock::Stack {
            id: DockId::new(name).unwrap(),
            panels: vec![id(name)],
        };
        let size = |dock: &Dock| {
            let minimum = node_minimum(&panels, dock);
            (minimum.width, minimum.height)
        };
        assert_eq!(size(&stack("a")), (320.0, 220.0));
        let split = Dock::Split {
            id: DockId::new("split").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![stack("a"), stack("b")],
        };
        assert_eq!(size(&split), (643.0, 244.0));
    }
}

#[cfg(test)]
mod default_sizes {
    use super::*;

    /// The sizes the Electron app gives a new and a dropped panel.
    #[test]
    fn a_terminal_and_a_review_open_at_their_sizes() {
        for (definition, default, drop) in [
            (&TERMINAL_DEFINITION, (640.0, 400.0), (520.0, 340.0)),
            (&REVIEW_DEFINITION, (640.0, 500.0), (540.0, 420.0)),
        ] {
            let size = |size: PanelSize| (size.width, size.height);
            assert_eq!(size(definition.default_size), default);
            assert_eq!(size(definition.drop_size), drop);
        }
    }
}
