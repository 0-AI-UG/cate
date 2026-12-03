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
    ToggleMinimap,
    ToggleTool,
    SelectTool,
    HandTool,
    ToggleCanvasToolbar,
}

pub struct CanvasActionSpec {
    pub action: CanvasAction,
    pub title: &'static str,
    pub key: Shortcut,
    /// Further fixed keys that also run the action.
    pub aliases: &'static [Shortcut],
    /// A panel that owns the keyboard (a terminal) or a text field keeps the key.
    pub yields_to_keyboard_owner: bool,
}

const fn spec(
    action: CanvasAction,
    title: &'static str,
    key: Shortcut,
    yields_to_keyboard_owner: bool,
) -> CanvasActionSpec {
    CanvasActionSpec {
        action,
        title,
        key,
        aliases: &[],
        yields_to_keyboard_owner,
    }
}

const fn shift(key: &'static str) -> Shortcut {
    Shortcut {
        shift: true,
        ..self::key(key)
    }
}

/// Canvas actions in declaration order.
pub const CANVAS_ACTIONS: &[CanvasActionSpec] = {
    use CanvasAction::*;
    &[
        CanvasActionSpec {
            aliases: &[
                Shortcut {
                    shift: true,
                    ..command("=")
                },
                command("+"),
            ],
            ..spec(ZoomIn, "Zoom In", command("="), false)
        },
        spec(ZoomOut, "Zoom Out", command("-"), false),
        spec(ZoomReset, "Reset Zoom", command("0"), false),
        spec(ZoomToFit, "Zoom to Fit", command("1"), false),
        spec(ZoomToSelection, "Zoom to Selection", command("2"), false),
        spec(
            FocusNext,
            "Next Panel",
            Shortcut {
                control: true,
                ..key("tab")
            },
            false,
        ),
        spec(
            FocusPrevious,
            "Previous Panel",
            Shortcut {
                control: true,
                shift: true,
                ..key("tab")
            },
            false,
        ),
        spec(
            AutoLayout,
            "Auto Layout Canvas",
            Shortcut {
                shift: true,
                ..command("l")
            },
            false,
        ),
        spec(
            TidyGrid,
            "Tidy Selected Panels into Grid",
            command("g"),
            true,
        ),
        spec(NavigateUp, "Navigate to Panel Above", command("up"), false),
        spec(
            NavigateDown,
            "Navigate to Panel Below",
            command("down"),
            false,
        ),
        spec(
            NavigateLeft,
            "Navigate to Panel Left",
            command("left"),
            false,
        ),
        spec(
            NavigateRight,
            "Navigate to Panel Right",
            command("right"),
            false,
        ),
        spec(PanUp, "Pan Canvas Up", shift("up"), true),
        spec(PanDown, "Pan Canvas Down", shift("down"), true),
        spec(PanLeft, "Pan Canvas Left", shift("left"), true),
        spec(PanRight, "Pan Canvas Right", shift("right"), true),
        spec(
            DeleteNode,
            "Delete Focused Panel",
            command("backspace"),
            true,
        ),
        spec(
            ToggleMinimap,
            "Toggle Minimap",
            Shortcut {
                shift: true,
                ..command("m")
            },
            false,
        ),
        // Control-Space is safe while typing (legacy); Shift-Space swallowed spaces.
        spec(
            ToggleTool,
            "Toggle Select / Hand Tool",
            Shortcut {
                control: true,
                ..key("space")
            },
            false,
        ),
        spec(
            SelectTool,
            "Select Tool",
            Shortcut {
                option: true,
                ..command("1")
            },
            false,
        ),
        spec(
            HandTool,
            "Hand Tool",
            Shortcut {
                option: true,
                ..command("2")
            },
            false,
        ),
        spec(
            ToggleCanvasToolbar,
            "Expand / Collapse Canvas Toolbar",
            Shortcut {
                option: true,
                ..command("b")
            },
            false,
        ),
    ]
};

/// The action a key press runs, if any.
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
        .find(|spec| pressed(&spec.key) || spec.aliases.iter().any(pressed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_binding_is_unique() {
        let mut seen = Vec::new();
        for spec in CANVAS_ACTIONS {
            for binding in std::iter::once(&spec.key).chain(spec.aliases) {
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
            let Shortcut {
                key,
                command,
                shift,
                option,
                control,
            } = spec.key;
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
        assert_eq!(action(shift("left")), Some(CanvasAction::PanLeft));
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
        let pan = find(shift("up")).unwrap();
        assert!(pan.yields_to_keyboard_owner);
        assert!(!find(command("0")).unwrap().yields_to_keyboard_owner);
    }
}
