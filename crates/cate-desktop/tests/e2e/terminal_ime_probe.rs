use super::{
    CanvasDocument, CanvasPorts, CompositionReset, LinkResolver, Request, TerminalPane,
    WorkspaceCanvas,
};
use cate_client::encode_terminal_input;
use cate_desktop::DesktopWorkspace;
use cate_model::{
    Batch, DockId, Document, EpochId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
    WindowId,
};
use cate_protocol::{
    terminal_rpc::{SessionId, SessionInfo, SessionState},
    terminal_screen::{Caret, Cursor, Frame, Metadata, Shape, Size},
};
use gpui_kit::{
    AnyWindowHandle, AsyncApp, Context, Entity, IntoElement, Render, Window, WindowOptions, div,
    prelude::*,
};
use objc2::{
    MainThreadMarker, msg_send,
    rc::Retained,
    runtime::{AnyProtocol, NSObjectProtocol},
};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSView};
use objc2_foundation::{NSRange, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::RefCell,
    error::Error,
    io, ptr,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const NO_RANGE: NSRange = NSRange::new(isize::MAX as usize, 0);

struct FixtureWindow(Entity<WorkspaceCanvas>);

impl Render for FixtureWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().child(self.0.clone())
    }
}

pub(crate) fn run() -> io::Result<()> {
    let fixture = cate_test_support::TestRun::new()?;
    let panel = PanelId::new("ime-terminal").unwrap();
    let initial = terminal(&panel, 1);
    let replacement = terminal(&panel, 2);
    let document = CanvasDocument {
        document: Arc::new(document(panel.clone())),
        layout: None,
        reveal_terminal: None,
        file_attachment: None,
        files_mount: None,
        browser_opened: Arc::default(),
        browser_traversal: Default::default(),
    };
    let folder = DesktopWorkspace::Local(fixture.root().to_owned());
    let (requests, input) = mpsc::channel(32);
    let ports = CanvasPorts {
        requests,
        demand: watch::channel(Default::default()).0,
        terminal_links: LinkResolver::default(),
        terminal_ime_reset: CompositionReset::default(),
        presence: watch::channel(None).0,
    };
    let result = Rc::new(RefCell::new(None));
    let finished = Rc::clone(&result);
    gpui_kit::application().run(move |cx| {
        cx.set_app_identity("dev.cate.terminal-ime-probe", "Cate Terminal IME Probe");
        gpui_kit::init(cx);
        // The canvas draws with the app theme, as the shipped entry installs it.
        crate::native_ui::design::install(Default::default(), None, cx);
        let options = WindowOptions::default();
        let canvas = cx.new(|cx| {
            WorkspaceCanvas::new(
                folder,
                &document,
                Arc::new([(panel.clone(), initial)].into()),
                Arc::default(),
                ports,
                cx,
            )
        });
        let Ok((window, _)) = gpui_kit::open_window(options, cx, |_, cx| {
            cx.new(|_| FixtureWindow(canvas.clone()))
        }) else {
            *finished.borrow_mut() = Some(Err(io::Error::other("could not open the probe window")));
            stop_event_loop();
            return;
        };
        cx.activate(true);
        cx.spawn(async move |cx| {
            let mut outcome =
                exercise(cx, window, canvas, document, panel, replacement, input).await;
            if outcome.is_ok() {
                outcome = exercise_editor(cx).await;
            }
            *finished.borrow_mut() =
                Some(outcome.map_err(|error| io::Error::other(error.to_string())));
            stop_event_loop();
        })
        .detach();
    });
    result.borrow_mut().take().unwrap_or_else(|| {
        Err(io::Error::other(
            "the window exited before the terminal probe finished",
        ))
    })
}

fn stop_event_loop() {
    // GPUI's Quit calls Cocoa terminate, which exits before main can return
    // the assertion status or clean up the isolated fixture directory.
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.stop(None);
    let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        Default::default(),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("create an AppKit wake event");
    app.postEvent_atStart(&event, true);
}

async fn exercise(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    canvas: Entity<WorkspaceCanvas>,
    document: CanvasDocument,
    panel: PanelId,
    replacement: TerminalPane,
    mut input: mpsc::Receiver<Request>,
) -> Result<(), Box<dyn Error>> {
    let view = window.update(cx, |_, window, cx| {
        window.activate_window();
        canvas.update(cx, |canvas, cx| {
            canvas.focus_terminal(&panel, &None, window, cx)
        });
        text_client(window)
    })?;
    let client = view.ok_or("the GPUI AppKit view did not expose NSTextInputClient")?;
    await_handler(cx, window, &canvas, &client).await?;
    let original = mark(&client, "に", NSRange::new(1, 0));
    require(
        original == (NSRange::new(0, 1), NSRange::new(1, 0)),
        "incorrect first marked range",
    )?;
    let ranges = mark(&client, "日本🚀", NSRange::new(2, 2));
    require(
        ranges == (NSRange::new(0, 4), NSRange::new(2, 2)),
        "incorrect UTF-16 composition range",
    )?;
    expect_input(&mut input, &panel, None)?;

    insert(&client, "日本🚀", NSRange::new(0, 4));
    expect_input(&mut input, &panel, Some((1, "日本🚀")))?;
    require(
        ranges_for(&client).0 == NO_RANGE,
        "commit retained marked text",
    )?;

    require(
        mark(&client, "旧", NSRange::new(1, 0)).0 == NSRange::new(0, 1),
        "second composition did not start",
    )?;
    window.update(cx, |_, _, cx| {
        canvas.update(cx, |canvas, cx| {
            canvas.update_workspace(
                &document,
                Arc::new([(panel.clone(), replacement)].into()),
                Arc::default(),
                cx,
            );
        });
    })?;
    insert(&client, "旧", NO_RANGE);
    expect_input(&mut input, &panel, None)?;

    await_handler(cx, window, &canvas, &client).await?;
    require(
        mark(&client, "新", NSRange::new(1, 0)).0 == NSRange::new(0, 1),
        "replacement composition did not start",
    )?;
    expect_input(&mut input, &panel, None)?;
    insert(&client, "新", NSRange::new(0, 1));
    expect_input(&mut input, &panel, Some((2, "新")))?;
    println!(
        "AppKit marked text produced no input, committed exact UTF-8 once, and discarded a commit for a retired terminal"
    );
    Ok(())
}

/// The workspace editor through the same AppKit text client: composition
/// sends no draft, a commit sends one exact draft and a canceled
/// composition leaves the text and drafts unchanged.
async fn exercise_editor(cx: &mut AsyncApp) -> Result<(), Box<dyn Error>> {
    use crate::native_ui::editor::{DraftBasis, EditorAction, EditorPane, EditorSnapshot};
    use cate_model::{TextBufferId, TextVersion};
    use cate_protocol::file_rpc::text::DiskObservation;

    let drafts = Rc::new(RefCell::new(Vec::<Option<String>>::new()));
    let observed = Rc::clone(&drafts);
    let snapshot = Arc::new(EditorSnapshot {
        title: "ime.txt".into(),
        text: Some("ab".into()),
        draft_basis: Some(DraftBasis {
            buffer: TextBufferId::new([1; 16])?,
            version: TextVersion {
                heads: vec![[2; 32]],
            },
        }),
        disk: Some(DiskObservation::Present),
        ..EditorSnapshot::default()
    });
    let (window, _) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| {
                    EditorPane::new(
                        snapshot,
                        move |action| {
                            if let EditorAction::Draft(draft) = action {
                                observed.borrow_mut().push(draft.text);
                            }
                        },
                        |_, _, _| {},
                    )
                })
            })
        })
        .map_err(|error| error.to_string())?;
    let client = window
        .update(cx, |_, window, _| {
            window.activate_window();
            text_client(window)
        })?
        .ok_or("the editor window did not expose NSTextInputClient")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while ranges_for(&client).1 == NO_RANGE && Instant::now() < deadline {
        cx.background_executor()
            .timer(Duration::from_millis(20))
            .await;
    }
    let caret = ranges_for(&client).1;
    require(
        caret != NO_RANGE && caret.length == 0 && caret.location <= 2,
        "the editor did not install its AppKit text handler",
    )?;
    let expected = {
        let mut text = String::from("ab");
        text.insert_str(caret.location, "日本");
        text
    };

    require(
        mark(&client, "に", NSRange::new(1, 0)).0 == NSRange::new(caret.location, 1),
        "incorrect editor marked range",
    )?;
    require(
        mark(&client, "日本", NSRange::new(2, 0)).0 == NSRange::new(caret.location, 2),
        "incorrect editor composition range",
    )?;
    require(
        drafts.borrow().is_empty(),
        "marked text sent an editor draft",
    )?;
    insert(&client, "日本", NO_RANGE);
    require(
        ranges_for(&client).0 == NO_RANGE,
        "the editor commit retained marked text",
    )?;
    require(
        *drafts.borrow() == [Some(expected.clone())],
        "the editor commit did not send exactly one draft",
    )?;

    require(
        mark(&client, "x", NSRange::new(1, 0)).0.length == 1,
        "the second editor composition did not start",
    )?;
    mark(&client, "", NSRange::new(0, 0));
    unmark(&client);
    require(
        ranges_for(&client).0 == NO_RANGE,
        "the canceled composition kept marked text",
    )?;
    require(
        drafts.borrow().len() == 1,
        "a canceled composition sent an editor draft",
    )?;
    println!(
        "AppKit marked text in the editor sent no draft, committed one exact draft, and a canceled composition left the text unchanged"
    );
    Ok(())
}

#[allow(unsafe_code)]
fn unmark(client: &NSView) {
    // The retained GPUI view implements NSTextInputClient's unmarkText.
    unsafe {
        let _: () = msg_send![client, unmarkText];
    }
}

fn text_client(window: &Window) -> Option<Retained<NSView>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
    let protocol = AnyProtocol::get(c"NSTextInputClient")?;
    app.windows()
        .to_vec()
        .into_iter()
        .filter_map(|window| window.contentView())
        .flat_map(|content| content.subviews().to_vec())
        .find(|view| {
            ptr::eq(Retained::as_ptr(view).cast(), handle.ns_view.as_ptr())
                && view.conformsToProtocol(protocol)
        })
}

async fn await_handler(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    canvas: &Entity<WorkspaceCanvas>,
    client: &NSView,
) -> Result<(), Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while ranges_for(client).1 == NO_RANGE && Instant::now() < deadline {
        cx.background_executor()
            .timer(Duration::from_millis(20))
            .await;
    }
    if ranges_for(client).1 != NO_RANGE {
        return Ok(());
    }
    let (active, focused, target, scope) = window.update(cx, |_, window, cx| {
        let canvas = canvas.read(cx);
        (
            window.is_window_active(),
            canvas.focus.is_focused(window),
            canvas.terminal_ime_target().is_some(),
            canvas.terminal_ime.scope().is_some(),
        )
    })?;
    Err(format!(
        "the terminal did not install its AppKit text handler (active={active}, focused={focused}, target={target}, scope={scope})"
    )
    .into())
}

#[allow(unsafe_code)]
fn mark(client: &NSView, text: &str, selection: NSRange) -> (NSRange, NSRange) {
    let text = NSString::from_str(text);
    // The retained GPUI view implements NSTextInputClient. NSString and
    // NSRange are the AppKit argument types for this selector.
    unsafe {
        let _: () = msg_send![client, setMarkedText: &*text, selectedRange: selection, replacementRange: NO_RANGE];
    }
    ranges_for(client)
}

#[allow(unsafe_code)]
fn insert(client: &NSView, text: &str, replacement: NSRange) {
    let text = NSString::from_str(text);
    // The retained NSTextInputClient accepts a concrete NSString and NSRange.
    unsafe {
        let _: () = msg_send![client, insertText: &*text, replacementRange: replacement];
    }
}

#[allow(unsafe_code)]
fn ranges_for(client: &NSView) -> (NSRange, NSRange) {
    // Both NSTextInputClient selectors return NSRange by value.
    unsafe {
        (
            msg_send![client, markedRange],
            msg_send![client, selectedRange],
        )
    }
}

fn expect_input(
    input: &mut mpsc::Receiver<Request>,
    panel: &PanelId,
    expected: Option<(u64, &str)>,
) -> io::Result<()> {
    let mut expected = expected;
    while let Ok(request) = input.try_recv() {
        if let Request::TerminalInput {
            panel: observed,
            cursor,
            input,
        } = request
        {
            let (terminal, text) = expected
                .take()
                .ok_or_else(|| io::Error::other("unexpected terminal input"))?;
            require(
                &observed == panel && cursor.terminal == terminal,
                "input used the wrong terminal attachment",
            )?;
            let encoded = encode_terminal_input(0, input.as_event());
            require(
                encoded.is_ok_and(|bytes| bytes == text.as_bytes()),
                "input differed from the UTF-8 commit",
            )?;
        }
    }
    require(
        expected.is_none(),
        "the terminal did not submit the UTF-8 commit",
    )
}

fn require(condition: bool, message: &str) -> io::Result<()> {
    condition
        .then_some(())
        .ok_or_else(|| io::Error::other(message))
}

fn document(panel: PanelId) -> Document {
    let mut document = Document::default();
    document
        .apply_batch(
            &Batch {
                discard: Default::default(),
                operations: vec![Operation::CreatePanel {
                    id: panel,
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "IME fixture".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main-dock").unwrap(),
                    },
                }],
            },
            |_| Ok(()),
        )
        .unwrap();
    document
}

fn terminal(panel: &PanelId, terminal: u64) -> TerminalPane {
    let epoch = EpochId::new("terminal-ime-probe").unwrap();
    TerminalPane {
        session: SessionInfo {
            id: SessionId {
                epoch: epoch.clone(),
                panel: panel.clone(),
                generation: terminal,
            },
            state: SessionState::Running,
            launch_operation: 0,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
            terminal: Some(terminal),
        },
        frame: Some(Arc::new(Frame {
            cursor: Cursor {
                epoch,
                terminal,
                revision: 1,
                viewport: 0,
            },
            size: Size {
                rows: 4,
                cols: 16,
                pixel_width: 0,
                pixel_height: 0,
            },
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                },
                modes: 0,
                palette: vec![[0; 3]; 269],
                links: Vec::new(),
                title: String::new(),
                history_lines: 0,
                scrolled_lines: 0,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells: vec![Default::default(); 64],
        })),
        writable: true,
        failed: false,
        scrolling: false,
        continuation_attachment: None,
        find: None,
        conversation: None,
        usage: None,
        prompt_queue: None,
        foreground: None,
        clipboard: None,
        launch_failed: false,
        exit: None,
        ports: Vec::new(),
        pending: false,
    }
}
