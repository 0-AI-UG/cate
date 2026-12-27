use super::*;
use cate_client::switch_question;
use cate_model::{Panel, Worktree};
use cate_protocol::ClosingAgent;

fn document() -> (Document, WorktreeId, WorktreeId, PanelId) {
    let mut document = Document::default();
    let (feature, removing) = (
        WorktreeId::new("feature").unwrap(),
        WorktreeId::new("removing").unwrap(),
    );
    for (id, status) in [
        (&feature, WorktreeStatus::Ready),
        (&removing, WorktreeStatus::Removing),
    ] {
        document.worktrees.insert(
            id.clone(),
            Worktree {
                path: format!("/work/{}", id.as_str()),
                color: "cyan".into(),
                label: None,
                pr_number: None,
                status,
            },
        );
    }
    let terminal = PanelId::new("terminal").unwrap();
    document.panels.insert(
        terminal.clone(),
        Panel {
            kind: PanelKind::Terminal,
            title: "Terminal".into(),
            canvas: None,
            worktree: Some(feature.clone()),
            fields: Default::default(),
        },
    );
    (document, feature, removing, terminal)
}

/// Legacy "switches the panel to the picked worktree through the client"
/// and "stays hidden for panel types that do not bind a worktree".
#[test]
fn a_terminal_tab_switch_shows_its_checkout_and_moves_the_same_panel() {
    let (mut document, feature, removing, terminal) = document();
    let root = Some("/work/repo");
    assert_eq!(
        current_checkout(&document, root, &terminal),
        Some(Some(feature.clone()))
    );
    assert_eq!(
        switch_operation(&document, &terminal, None),
        Some(Operation::SetPanelWorktree {
            id: terminal.clone(),
            worktree: None,
        })
    );
    assert_eq!(
        switch_operation(&document, &terminal, Some(feature.clone())),
        None
    );

    // An unbound terminal works in the primary checkout.
    document.panels.get_mut(&terminal).unwrap().worktree = None;
    assert_eq!(current_checkout(&document, root, &terminal), Some(None));
    // Review shows the edits of one checkout, so its tab switches too.
    document.panels.get_mut(&terminal).unwrap().kind = PanelKind::Review;
    assert_eq!(current_checkout(&document, root, &terminal), Some(None));
    // A checkout being removed shows no switch.
    document.panels.get_mut(&terminal).unwrap().worktree = Some(removing);
    assert_eq!(current_checkout(&document, root, &terminal), None);

    let browser = PanelId::new("browser").unwrap();
    document.panels.insert(
        browser.clone(),
        Panel {
            kind: PanelKind::Browser,
            title: "Browser".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
    );
    assert_eq!(current_checkout(&document, root, &browser), None);
}

/// Legacy "selects the working path for an unbound panel and waits for a
/// second ready checkout": a single checkout shows no switch.
#[test]
fn the_switch_waits_for_a_second_ready_checkout() {
    let (mut document, feature, _, terminal) = document();
    document.worktrees.get_mut(&feature).unwrap().status = WorktreeStatus::Creating;
    document.panels.get_mut(&terminal).unwrap().worktree = None;
    assert_eq!(
        current_checkout(&document, Some("/work/repo"), &terminal),
        None
    );
    document.worktrees.get_mut(&feature).unwrap().status = WorktreeStatus::Ready;
    assert_eq!(
        current_checkout(&document, Some("/work/repo"), &terminal),
        Some(None)
    );
}

#[test]
fn switching_a_busy_terminal_asks_like_legacy() {
    assert_eq!(
        switch_question(Some("vim"), None, "Terminal"),
        "vim is running in Terminal. Switch the worktree anyway?"
    );
    assert_eq!(
        switch_question(None, None, "Terminal"),
        "A process is running in Terminal. Switch the worktree anyway?"
    );
    let agent = |resumes| ClosingAgent {
        name: "Codex".into(),
        ready: false,
        resumes,
    };
    assert_eq!(
        switch_question(Some("codex"), Some(&agent(true)), "Terminal"),
        "Codex is working in Terminal. Interrupt it and continue its session in the other \
         worktree?"
    );
    assert_eq!(
        switch_question(Some("codex"), Some(&agent(false)), "Terminal"),
        "codex is running in Terminal. Switch the worktree anyway?"
    );
}

#[test]
fn the_tab_list_puts_the_lens_on_its_checkout_and_takes_it_off() {
    assert_eq!(
        focus_label("feature", false),
        "Focus \u{201c}feature\u{201d} on canvas"
    );
    assert_eq!(focus_label("feature", true), "Clear focus");
}

#[test]
fn a_files_tab_switches_and_asks_only_for_edits_no_other_panel_shows() {
    let (mut document, _, _, panel) = document();
    let editor = |file: &str| Panel {
        kind: PanelKind::Editor,
        title: file.into(),
        canvas: None,
        worktree: None,
        fields: [(
            "filePath".into(),
            serde_json::json!({"encoding": "utf8", "path": file}),
        )]
        .into(),
    };
    document.panels.insert(panel.clone(), editor("a.rs"));
    let root = Some("/work/repo");
    assert_eq!(current_checkout(&document, root, &panel), Some(None));
    let other = PanelId::new("other").unwrap();
    document.panels.insert(other.clone(), editor("b.rs"));
    assert!(!shown_elsewhere(&document, &panel));
    document.panels.insert(other.clone(), editor("a.rs"));
    assert!(shown_elsewhere(&document, &panel));
    document.panels.get_mut(&other).unwrap().worktree = Some(WorktreeId::new("feature").unwrap());
    assert!(!shown_elsewhere(&document, &panel));
    assert_eq!(
        unsaved_switch_question("a.rs"),
        "a.rs has unsaved changes. Switch the worktree anyway?"
    );
}
