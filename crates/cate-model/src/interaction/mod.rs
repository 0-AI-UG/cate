//! The canvas action registry: each action's title and default key, ported
//! from the legacy canvas action declarations. Pure; the desktop decides what
//! an action does and which focused surface keeps a key first.

/// A key binding. `key` uses lower-case platform key names (`"up"`, `"tab"`,
/// `"backspace"`, `"="`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub key: &'static str,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

const fn key(key: &'static str) -> Shortcut {
    Shortcut {
        key,
        command: false,
        shift: false,
        option: false,
        control: false,
    }
}
const fn command(key: &'static str) -> Shortcut {
    Shortcut {
        command: true,
        ..self::key(key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CanvasAction {
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ZoomToFit,
    ZoomToSelection,
    FocusNext,
    FocusPrevious,
    AutoLayout,
    TidyGrid,
    NavigateUp,
    NavigateDown,
    NavigateLeft,
    NavigateRight,
    PanUp,
    PanDown,
    PanLeft,
    PanRight,
    DeleteNode,
    SelectAllNodes,
    DeleteSelection,
    ToggleMinimap,
    ToggleTool,
    SelectTool,
    HandTool,
    ToggleCanvasToolbar,
    NewNote,
    NewArea,
}

pub struct CanvasActionSpec {
    pub action: CanvasAction,
    /// The id a custom shortcut is stored under.
    pub id: &'static str,
    pub title: &'static str,
    /// None until a person records one.
    pub key: Option<Shortcut>,
    /// Further fixed keys that also run the action while it is bound.
    pub aliases: &'static [Shortcut],
    /// A panel that owns the keyboard (a terminal) keeps the key.
    pub yields_to_keyboard_owner: bool,
    /// A focused text field or web page keeps the key.
    pub yields_to_text: bool,
    /// Only the canvas itself gives this key, no list or button on it.
    pub yields_to_list: bool,
    /// A held key runs the action once.
    pub no_repeat: bool,
}

impl CanvasActionSpec {
    const fn yields_to_owner(self) -> Self {
        Self {
            yields_to_keyboard_owner: true,
            ..self
        }
    }
    const fn yields_to_text(self) -> Self {
        Self {
            yields_to_text: true,
            ..self
        }
    }
    const fn yields_to_list(self) -> Self {
        Self {
            yields_to_list: true,
            ..self
        }
    }
    const fn no_repeat(self) -> Self {
        Self {
            no_repeat: true,
            ..self
        }
    }
}

const fn spec(
    action: CanvasAction,
    id: &'static str,
    title: &'static str,
    key: Shortcut,
) -> CanvasActionSpec {
    CanvasActionSpec {
        action,
        id,
        title,
        key: Some(key),
        aliases: &[],
        yields_to_keyboard_owner: false,
        yields_to_text: false,
        yields_to_list: false,
        no_repeat: false,
    }
}

const fn unbound(action: CanvasAction, id: &'static str, title: &'static str) -> CanvasActionSpec {
    CanvasActionSpec {
        key: None,
        ..spec(action, id, title, key(""))
    }
}

const fn shift(key: Shortcut) -> Shortcut {
    Shortcut { shift: true, ..key }
}
const fn option(key: Shortcut) -> Shortcut {
    Shortcut {
        option: true,
        ..key
    }
}
const fn control(key: Shortcut) -> Shortcut {
    Shortcut {
        control: true,
        ..key
    }
}

/// Canvas actions in declaration order.
pub const CANVAS_ACTIONS: &[CanvasActionSpec] = {
    use CanvasAction::*;
    &[
        CanvasActionSpec {
            aliases: &[shift(command("=")), command("+")],
            ..spec(ZoomIn, "zoomIn", "Zoom In", command("="))
        },
        spec(ZoomOut, "zoomOut", "Zoom Out", command("-")),
        spec(ZoomReset, "zoomReset", "Reset Zoom", command("0")),
        spec(ZoomToFit, "zoomToFit", "Zoom to Fit", command("1")),
        spec(
            ZoomToSelection,
            "zoomToSelection",
            "Zoom to Selection",
            command("2"),
        ),
        spec(FocusNext, "focusNext", "Next Panel", control(key("tab"))),
        spec(
            FocusPrevious,
            "focusPrevious",
            "Previous Panel",
            control(shift(key("tab"))),
        ),
        spec(
            AutoLayout,
            "autoLayout",
            "Auto Layout Canvas",
            shift(command("l")),
        )
        .yields_to_text(),
        spec(
            TidyGrid,
            "tidyGrid",
            "Tidy Selection into Grid",
            command("g"),
        )
        .yields_to_owner()
        .yields_to_text(),
        // Command-arrows are line start and end in a shell and in text.
        spec(
            NavigateUp,
            "navigateUp",
            "Navigate to Panel Above",
            command("up"),
        )
        .yields_to_owner()
        .yields_to_text(),
        spec(
            NavigateDown,
            "navigateDown",
            "Navigate to Panel Below",
            command("down"),
        )
        .yields_to_owner()
        .yields_to_text(),
        spec(
            NavigateLeft,
            "navigateLeft",
            "Navigate to Panel Left",
            command("left"),
        )
        .yields_to_owner()
        .yields_to_text(),
        spec(
            NavigateRight,
            "navigateRight",
            "Navigate to Panel Right",
            command("right"),
        )
        .yields_to_owner()
        .yields_to_text(),
        spec(PanUp, "panUp", "Pan Canvas Up", shift(key("up"))).yields_to_text(),
        spec(PanDown, "panDown", "Pan Canvas Down", shift(key("down"))).yields_to_text(),
        spec(PanLeft, "panLeft", "Pan Canvas Left", shift(key("left"))).yields_to_text(),
        spec(
            PanRight,
            "panRight",
            "Pan Canvas Right",
            shift(key("right")),
        )
        .yields_to_text(),
        spec(
            DeleteNode,
            "deleteNode",
            "Delete Focused Panel",
            command("backspace"),
        )
        .yields_to_owner()
        .yields_to_text()
        .no_repeat(),
        spec(SelectAllNodes, "selectAllNodes", "Select All", command("a"))
            .yields_to_owner()
            .yields_to_text()
            .yields_to_list(),
        CanvasActionSpec {
            aliases: &[key("delete")],
            ..spec(
                DeleteSelection,
                "deleteSelection",
                "Delete Selection",
                key("backspace"),
            )
        }
        .yields_to_owner()
        .yields_to_text()
        .yields_to_list()
        .no_repeat(),
        spec(
            ToggleMinimap,
            "toggleMinimap",
            "Toggle Minimap",
            shift(command("m")),
        ),
        // Control-Space is a shell's NUL and an editor's suggestions;
        // Shift-Space swallowed spaces.
        spec(
            ToggleTool,
            "toggleTool",
            "Toggle Select / Hand Tool",
            control(key("space")),
        )
        .yields_to_owner()
        .yields_to_text()
        .no_repeat(),
        spec(
            SelectTool,
            "selectTool",
            "Select Tool",
            option(command("1")),
        ),
        spec(HandTool, "handTool", "Hand Tool", option(command("2"))),
        spec(
            ToggleCanvasToolbar,
            "toggleCanvasToolbar",
            "Expand / Collapse Canvas Toolbar",
            option(command("b")),
        )
        .no_repeat(),
        unbound(NewNote, "newNote", "New Note"),
        unbound(NewArea, "newArea", "New Area (Around Selection)"),
    ]
};

/// The action a key press runs by default, if any.
pub fn canvas_action(
    key: &str,
    command: bool,
    shift: bool,
    option: bool,
    control: bool,
) -> Option<&'static CanvasActionSpec> {
    let pressed = |binding: &Shortcut| {
        binding.key == key
            && binding.command == command
            && binding.shift == shift
            && binding.option == option
            && binding.control == control
    };
    CANVAS_ACTIONS
        .iter()
        .find(|spec| spec.key.iter().chain(spec.aliases).any(pressed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_binding_is_unique() {
        let mut seen = Vec::new();
        for spec in CANVAS_ACTIONS {
            for binding in spec.key.iter().chain(spec.aliases) {
                assert!(!seen.contains(binding), "{binding:?} bound twice");
                seen.push(*binding);
            }
        }
        let actions: BTreeSet<_> = CANVAS_ACTIONS.iter().map(|spec| spec.action).collect();
        assert_eq!(actions.len(), CANVAS_ACTIONS.len());
    }

    #[test]
    fn declared_canvas_actions_resolve_to_their_default_bindings() {
        for spec in CANVAS_ACTIONS {
            let Some(Shortcut {
                key,
                command,
                shift,
                option,
                control,
            }) = spec.key
            else {
                assert!(spec.aliases.is_empty());
                continue;
            };
            assert_eq!(
                canvas_action(key, command, shift, option, control).map(|bound| bound.action),
                Some(spec.action)
            );
        }
        assert_eq!(
            canvas_action("space", false, false, false, true).map(|bound| bound.action),
            Some(CanvasAction::ToggleTool)
        );
        assert!(canvas_action("space", false, true, false, false).is_none());
    }

    #[test]
    fn legacy_defaults_resolve() {
        let find = |s: Shortcut| canvas_action(s.key, s.command, s.shift, s.option, s.control);
        let action = |shortcut| find(shortcut).map(|spec| spec.action);
        assert_eq!(action(command("=")), Some(CanvasAction::ZoomIn));
        assert_eq!(action(command("+")), Some(CanvasAction::ZoomIn));
        assert_eq!(action(command("1")), Some(CanvasAction::ZoomToFit));
        assert_eq!(action(command("up")), Some(CanvasAction::NavigateUp));
        assert_eq!(action(shift(key("left"))), Some(CanvasAction::PanLeft));
        assert_eq!(
            action(Shortcut {
                control: true,
                shift: true,
                ..key("tab")
            }),
            Some(CanvasAction::FocusPrevious)
        );
        assert_eq!(
            action(Shortcut {
                shift: true,
                ..command("m")
            }),
            Some(CanvasAction::ToggleMinimap)
        );
        assert_eq!(
            action(Shortcut {
                control: true,
                ..key("space")
            }),
            Some(CanvasAction::ToggleTool)
        );
        assert_eq!(
            action(Shortcut {
                option: true,
                ..command("2")
            }),
            Some(CanvasAction::HandTool)
        );
        assert_eq!(
            action(Shortcut {
                option: true,
                ..command("b")
            }),
            Some(CanvasAction::ToggleCanvasToolbar)
        );
        assert_eq!(action(key("space")), None);
        assert_eq!(action(key("up")), None);
        assert_eq!(action(command("z")), None);
    }

    /// Which keys a terminal, a text field and key repeat keep, as Electron
    /// declares them.
    #[test]
    fn canvas_actions_yield_their_keys_like_electron() {
        let ids = |keeps: fn(&CanvasActionSpec) -> bool| {
            CANVAS_ACTIONS
                .iter()
                .filter(|spec| keeps(spec))
                .map(|spec| spec.id)
                .collect::<Vec<_>>()
        };
        let arrows = [
            "navigateUp",
            "navigateDown",
            "navigateLeft",
            "navigateRight",
        ];
        let selection = ["selectAllNodes", "deleteSelection"];
        let owner = [
            &["tidyGrid"][..],
            &arrows,
            &["deleteNode"],
            &selection,
            &["toggleTool"],
        ]
        .concat();
        assert_eq!(ids(|spec| spec.yields_to_keyboard_owner), owner);
        let pans = ["panUp", "panDown", "panLeft", "panRight"];
        let text = [
            &["autoLayout", "tidyGrid"][..],
            &arrows,
            &pans,
            &["deleteNode"],
            &selection,
            &["toggleTool"],
        ]
        .concat();
        assert_eq!(ids(|spec| spec.yields_to_text), text);
        assert_eq!(ids(|spec| spec.yields_to_list), selection);
        assert_eq!(
            ids(|spec| spec.no_repeat),
            [
                "deleteNode",
                "deleteSelection",
                "toggleTool",
                "toggleCanvasToolbar"
            ]
        );
    }
}
