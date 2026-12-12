use super::*;
use cate_model::{Axis, CanvasId, DockId, NodeId, Panel, Rect};

fn id(name: &str) -> PanelId {
    PanelId::new(name).unwrap()
}
fn ids(names: &[&str]) -> Vec<PanelId> {
    names.iter().map(|name| id(name)).collect()
}
fn window() -> WindowId {
    WindowId::new("detached").unwrap()
}
fn apply(document: &mut Document, operation: Operation) {
    document
        .apply_batch(
            &Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
}
fn create(document: &mut Document, name: &str, kind: PanelKind, target: PlacementTarget) {
    let panel = Panel {
        kind,
        title: name.into(),
        canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new(name).unwrap()),
        worktree: None,
        fields: Default::default(),
    };
    apply(
        document,
        Operation::CreatePanel {
            id: id(name),
            panel,
            target,
        },
    );
}
fn on_canvas(canvas: &str, name: &str) -> PlacementTarget {
    PlacementTarget::CanvasNode {
        canvas: CanvasId::new(canvas).unwrap(),
        node: NodeId::new(name).unwrap(),
        stack: DockId::new(format!("stack-{name}")).unwrap(),
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        },
    }
}

/// The main window: an Editor `file`, a Terminal `shell`, a canvas `plan`
/// with a Terminal `build`. The detached window: a canvas `side` with a
/// Terminal `watch`, beside a Terminal `logs`.
fn document() -> Document {
    let mut document = Document::default();
    let stack = |name: &str| DockId::new(name).unwrap();
    let tab = |name: &str| PlacementTarget::Tab {
        stack: stack(name),
        index: 0,
    };
    let open = |window, name| PlacementTarget::Window {
        window,
        stack: stack(name),
    };
    create(
        &mut document,
        "file",
        PanelKind::Editor,
        open(WindowId::main(), "main"),
    );
    create(&mut document, "shell", PanelKind::Terminal, tab("main"));
    create(&mut document, "plan", PanelKind::Canvas, tab("main"));
    create(
        &mut document,
        "build",
        PanelKind::Terminal,
        on_canvas("plan", "build"),
    );
    create(
        &mut document,
        "side",
        PanelKind::Canvas,
        open(window(), "detached"),
    );
    create(
        &mut document,
        "watch",
        PanelKind::Terminal,
        on_canvas("side", "watch"),
    );
    create(
        &mut document,
        "logs",
        PanelKind::Terminal,
        PlacementTarget::Split {
            stack: stack("detached"),
            axis: Axis::Horizontal,
            ratio: 0.5,
            before: false,
            split: stack("split"),
            new_stack: stack("logs"),
        },
    );
    document
}

#[test]
fn a_close_removes_the_panels_on_its_canvases_but_not_the_moved_ones() {
    let document = document();
    let close = |names: &[&str], moves: &Moves| {
        removal(&document, &Target::Panels(ids(names)), moves).unwrap()
    };
    let none = Moves::new();
    assert_eq!(
        close(&["plan", "file"], &none).roots,
        ids(&["plan", "file"])
    );
    assert_eq!(
        close(&["plan", "file"], &none).removed,
        ids(&["plan", "file", "build"])
    );
    // Close All Panels names the canvas and what is on it: one removal each.
    assert_eq!(close(&["build", "plan"], &none).roots, ids(&["plan"]));
    assert_eq!(
        close(&["build", "plan"], &none).removed,
        ids(&["build", "plan"])
    );
    let moves = vec![(id("build"), on_canvas("side", "moved"))];
    assert_eq!(close(&["plan"], &moves).removed, ids(&["plan"]));
    assert_eq!(
        removal(&document, &Target::Panels(ids(&["gone"])), &none),
        None
    );
}

#[test]
fn a_window_closes_every_panel_in_it_after_one_question() {
    let mut document = document();
    let target = Target::Window(window());
    let left = removal(&document, &target, &Moves::new()).unwrap();
    assert_eq!(left.removed, ids(&["logs", "side", "watch"]));
    assert_eq!(
        bulk_question(&target, &left).as_deref(),
        Some("Close this window and its 3 panels?")
    );
    apply(&mut document, Operation::RemovePanel { id: id("side") });
    let left = removal(&document, &target, &Moves::new()).unwrap();
    assert_eq!(
        bulk_question(&target, &left).as_deref(),
        Some("Close this window and its 1 panel?")
    );
    apply(&mut document, Operation::RemovePanel { id: id("logs") });
    assert_eq!(removal(&document, &target, &Moves::new()), None);

    let several = Target::Panels(ids(&["file", "shell"]));
    let left = removal(&document, &several, &Moves::new()).unwrap();
    assert_eq!(
        bulk_question(&several, &left).as_deref(),
        Some("Close 2 panels?")
    );
    let one = Target::Panels(ids(&["file"]));
    let left = removal(&document, &one, &Moves::new()).unwrap();
    assert_eq!(bulk_question(&one, &left), None);
}

fn blocker(panel: &str, work: ClosingWork, stamp: &str) -> CloseBlocker {
    CloseBlocker {
        panel: id(panel),
        work,
        stamp: stamp.into(),
    }
}

#[test]
fn each_file_and_program_asks_once_and_new_work_asks_again() {
    let vim = || ClosingWork::Program {
        name: Some("vim".into()),
    };
    let blockers = || {
        vec![
            blocker("a", ClosingWork::UnsavedFile, "text 1"),
            blocker("t", vim(), "program 1"),
            blocker("b", ClosingWork::UnsavedFile, "text 1"),
        ]
    };
    let nothing = BTreeMap::new();
    assert_eq!(
        questions(blockers(), &nothing),
        vec![
            (ids(&["a", "b"]), ClosingWork::UnsavedFile, "text 1".into()),
            (ids(&["t"]), vim(), "program 1".into()),
        ]
    );
    let answered: BTreeMap<_, _> = [
        (id("a"), "text 1".to_owned()),
        (id("b"), "text 1".to_owned()),
        (id("t"), "program 0".to_owned()),
    ]
    .into();
    assert_eq!(
        questions(blockers(), &answered),
        vec![(ids(&["t"]), vim(), "program 1".into())]
    );
}

fn edits(
    document: &Document,
    target: &Target,
    moves: &Moves,
    discard: &[&str],
    finished: &[&str],
    recover: bool,
) -> (Vec<Operation>, usize) {
    let left = removal(document, target, moves).unwrap();
    let discard = discard
        .iter()
        .map(|name| (id(name), Discard::Work("work".into())))
        .collect();
    let batch = batch(
        document,
        target,
        &left,
        moves,
        discard,
        |panel| finished.contains(&panel.as_str()),
        recover,
    );
    (batch.operations, batch.discard.len())
}

#[test]
fn one_removal_takes_every_panel_and_carries_every_answer() {
    let document = document();
    let remove = |name: &str| Operation::RemovePanel { id: id(name) };
    let target = Target::Panels(ids(&["file", "plan", "shell"]));
    let moves = vec![(id("build"), on_canvas("side", "moved"))];
    assert_eq!(
        edits(&document, &target, &moves, &["file"], &["shell"], true),
        (
            vec![
                Operation::MovePanel {
                    id: id("build"),
                    target: on_canvas("side", "moved"),
                },
                remove("file"),
                remove("plan"),
                remove("shell"),
            ],
            1
        )
    );
    // Alone, a finished terminal keeps its last screen for Undo, until the
    // runtime refuses that.
    let shell = Target::Panels(ids(&["shell"]));
    let alone = |finished: &[&str], recover| {
        edits(&document, &shell, &Moves::new(), &[], finished, recover)
    };
    let kept = Operation::CloseRecoverableTerminal { id: id("shell") };
    assert_eq!(alone(&["shell"], true), (vec![kept], 0));
    assert_eq!(alone(&["shell"], false), (vec![remove("shell")], 0));
    assert_eq!(alone(&[], true), (vec![remove("shell")], 0));
}

#[test]
fn a_window_is_restorable_only_while_nothing_in_it_is_lost() {
    let document = document();
    let target = Target::Window(window());
    let close = |discard: &[&str], finished: &[&str], recover| {
        edits(
            &document,
            &target,
            &Moves::new(),
            discard,
            finished,
            recover,
        )
    };
    let kept = (
        vec![Operation::CloseRecoverableWindow { window: window() }],
        0,
    );
    let closed = |answers| (vec![Operation::CloseWindow { window: window() }], answers);
    assert_eq!(close(&[], &["watch", "logs"], true), kept);
    assert_eq!(close(&[], &["watch", "logs"], false), closed(0));
    assert_eq!(close(&[], &["watch"], true), closed(0));
    assert_eq!(close(&["logs"], &["watch"], true), closed(1));
}
