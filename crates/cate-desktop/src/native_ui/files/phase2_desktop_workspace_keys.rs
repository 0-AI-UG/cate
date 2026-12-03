use super::{
    CollapseEntry, ExpandEntry, FILES_TREE_CONTEXT, NextEntry, OpenEntry, PreviousEntry,
    tree_key_bindings,
};
use gpui_kit::{Action, KeyContext, Keymap, Keystroke};

#[test]
fn files_tree_binds_arrows_and_return_in_its_own_context() {
    let keymap = Keymap::new(tree_key_bindings().into());
    let tree_context = [KeyContext::parse(FILES_TREE_CONTEXT).unwrap()];
    let unrelated_context = [KeyContext::parse("WorkspaceEditor").unwrap()];
    let cases: [(&str, &dyn Action); 5] = [
        ("down", &NextEntry),
        ("up", &PreviousEntry),
        ("left", &CollapseEntry),
        ("right", &ExpandEntry),
        ("enter", &OpenEntry),
    ];
    for (key, expected_action) in cases {
        let input = [Keystroke::parse(key).unwrap()];
        let (bindings, pending) = keymap.bindings_for_input(&input, &tree_context);
        assert!(!pending, "{key}");
        assert_eq!(bindings.len(), 1, "{key}");
        assert!(bindings[0].action().partial_eq(expected_action), "{key}");
        assert!(
            keymap
                .bindings_for_input(&input, &unrelated_context)
                .0
                .is_empty(),
            "{key} escaped the Files tree"
        );
    }
}

#[test]
fn files_tree_does_not_consume_unbound_plain_keys() {
    let keymap = Keymap::new(tree_key_bindings().into());
    let context = [KeyContext::parse(FILES_TREE_CONTEXT).unwrap()];
    for key in ["a", "tab", "escape", "delete", "space"] {
        let input = [Keystroke::parse(key).unwrap()];
        let (bindings, pending) = keymap.bindings_for_input(&input, &context);
        assert!(
            bindings.is_empty(),
            "unexpected Files tree binding for {key}"
        );
        assert!(!pending, "{key}");
    }
}

#[test]
#[ignore = "gap: files-tree-clipboard-key-bindings"]
fn files_tree_routes_native_copy_and_paste_keys_to_its_own_actions() {
    let keymap = Keymap::new(tree_key_bindings().into());
    let context = [KeyContext::parse(FILES_TREE_CONTEXT).unwrap()];
    for key in ["cmd-c", "cmd-v"] {
        let input = [Keystroke::parse(key).unwrap()];
        let (bindings, pending) = keymap.bindings_for_input(&input, &context);
        assert!(!pending, "{key}");
        assert_eq!(
            bindings.len(),
            1,
            "{key} must dispatch a Files tree clipboard action"
        );
        assert!(
            keymap.bindings_for_input(&input, &[]).0.is_empty(),
            "{key} must not intercept copy or paste outside Files"
        );
    }
}
