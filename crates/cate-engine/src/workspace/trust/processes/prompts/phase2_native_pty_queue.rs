use super::*;
use cate_foundation::{NativePty, NativePtySize};
use cate_model::{EpochId, PanelId};
use cate_test_support::TestRun;
use std::{fs, process::Child, thread::sleep};

struct Terminal {
    pty: NativePty,
    child: Child,
    unconsumed: Vec<u8>,
}

impl Terminal {
    fn open(root: &Path) -> Self {
        let script = "/bin/stty -echo || exit 1; printf 'ready\\n'; while IFS= read -r line; do printf 'received:%s\\n' \"$line\"; done";
        let (pty, child) = NativePty::spawn(
            Path::new("/bin/sh"),
            &["-c".into(), script.into()],
            &BTreeMap::new(),
            root,
            NativePtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
        )
        .unwrap();
        let mut terminal = Self {
            pty,
            child,
            unconsumed: Vec::new(),
        };
        assert_eq!(terminal.line(), "ready");
        terminal
    }

    fn line(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(end) = self.unconsumed.iter().position(|byte| *byte == b'\n') {
                let line: Vec<_> = self.unconsumed.drain(..=end).collect();
                return String::from_utf8(line)
                    .unwrap()
                    .trim_end_matches(['\r', '\n'])
                    .to_owned();
            }
            assert!(
                Instant::now() < deadline,
                "native terminal did not receive a line"
            );
            let mut chunk = [0; 1024];
            match self.pty.read(&mut chunk) {
                Ok(0) => panic!("native terminal exited without output"),
                Ok(count) => self.unconsumed.extend_from_slice(&chunk[..count]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("native terminal output failed: {error}"),
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn change(queue: &mut Queue, action: PromptAction) -> Result<PromptQueue, RpcError> {
    queue.change(
        PromptChange {
            session: SessionId {
                epoch: EpochId::new("queue-fixture").unwrap(),
                panel: PanelId::new("agent").unwrap(),
                generation: 1,
            },
            expected_revision: queue.revision,
            action,
        },
        false,
    )
}

fn enqueue(queue: &mut Queue, text: &str) -> u64 {
    change(
        queue,
        PromptAction::Enqueue {
            text: text.into(),
            now: false,
        },
    )
    .unwrap()
    .prompts
    .last()
    .unwrap()
    .id
}

fn submit(queue: &mut Queue, terminal: &mut Terminal, text: &str) {
    assert_eq!(queue.items[0].text, text);
    queue.drive(Some(&mut terminal.pty), 1, false, true, Link::default());
    assert_eq!(queue.items[0].state, PromptState::Sending);
    let revision = queue.revision;
    queue.drive(Some(&mut terminal.pty), 1, false, true, Link::default());
    assert_eq!(
        queue.revision, revision,
        "duplicate ready must not submit another prompt"
    );
    // The agent answers the paste; its Enter goes once that rested.
    queue.drive(Some(&mut terminal.pty), 2, false, true, Link::default());
    assert_eq!(queue.items[0].state, PromptState::Sending);
    sleep(ANSWER_QUIET);
    queue.drive(Some(&mut terminal.pty), 2, false, true, Link::default());
    assert_eq!(queue.items[0].state, PromptState::AwaitingConsumption);
    assert_eq!(terminal.line(), format!("received:{text}"));
}

fn expire_submitted(queue: &mut Queue, terminal: &mut Terminal) {
    let Some(Delivery::Submitted { deadline }) = &mut queue.delivery else {
        panic!("the physical prompt must be submitted before expiring its deadline");
    };
    *deadline = Instant::now();
    queue.drive(Some(&mut terminal.pty), 2, false, true, Link::default());
    assert_eq!(queue.items[0].state, PromptState::Failed);
}

#[test]
fn a_ready_native_terminal_takes_one_attachment_prompt_and_confirms_consumption() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("context.txt"), b"Exact private text\n").unwrap();
    let mut terminal = Terminal::open(&workspace);
    let mut queue = Queue::new(watch::channel(()).0, Some(&workspace));
    let receipt = change(
        &mut queue,
        PromptAction::EnqueueWithFiles {
            text: "fix it".into(),
            files: vec!["context.txt".into()],
            now: false,
        },
    )
    .unwrap();
    assert_eq!(receipt.prompts[0].files, 1);
    submit(&mut queue, &mut terminal, "fix it");
    let context = queue.take_file_context().unwrap();
    queue.started_turn();
    assert_eq!(
        context,
        format!(
            "Files attached to this prompt:\n- {}",
            workspace.join("context.txt").display()
        )
    );
    assert!(queue.items.is_empty() && queue.files.is_empty());
}

#[test]
fn a_native_terminal_receives_three_queued_prompts_in_distinct_ready_intervals() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let mut terminal = Terminal::open(fixture.root());
    let mut queue = Queue::default();
    for text in ["one", "two", "three"] {
        enqueue(&mut queue, text);
    }
    let before = queue.revision;
    queue.drive(Some(&mut terminal.pty), 1, false, false, Link::default());
    assert_eq!(queue.revision, before);
    for (index, text) in ["one", "two", "three"].into_iter().enumerate() {
        submit(&mut queue, &mut terminal, text);
        assert_eq!(queue.items.len(), 3 - index);
        assert!(
            queue.items[1..]
                .iter()
                .all(|prompt| prompt.state == PromptState::Queued)
        );
        queue.started_turn();
        assert_eq!(queue.items.len(), 2 - index);
        let before = queue.revision;
        queue.drive(Some(&mut terminal.pty), 3, false, false, Link::default());
        assert_eq!(queue.revision, before);
    }
    assert!(queue.items.is_empty());
}

#[test]
fn a_failed_native_prompt_blocks_the_successor_until_a_late_turn() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let mut terminal = Terminal::open(fixture.root());
    let mut queue = Queue::default();
    let first = enqueue(&mut queue, "go");
    let next = enqueue(&mut queue, "next");
    submit(&mut queue, &mut terminal, "go");
    expire_submitted(&mut queue, &mut terminal);
    let before = queue.revision;
    queue.drive(Some(&mut terminal.pty), 3, false, true, Link::default());
    assert_eq!(queue.revision, before);
    assert_eq!(queue.items[0].id, first);
    assert_eq!(queue.items[1].state, PromptState::Queued);

    queue.started_turn();
    assert_eq!(queue.items.len(), 1);
    assert_eq!(queue.items[0].id, next);
    queue.drive(Some(&mut terminal.pty), 3, false, false, Link::default());
    assert_eq!(queue.items[0].state, PromptState::Queued);
    submit(&mut queue, &mut terminal, "next");
    queue.started_turn();
    assert!(queue.items.is_empty());
}

#[test]
fn a_native_prompt_can_be_withdrawn_while_queued_or_failed_but_not_in_flight() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let mut terminal = Terminal::open(fixture.root());
    let mut queue = Queue::default();
    let first = enqueue(&mut queue, "first");
    let discarded = enqueue(&mut queue, "discarded");
    let next = enqueue(&mut queue, "last");
    submit(&mut queue, &mut terminal, "first");
    assert!(
        matches!(change(&mut queue, PromptAction::Withdraw { id: first }), Err(error) if error.code == Code::Conflict)
    );
    let receipt = change(&mut queue, PromptAction::Withdraw { id: discarded }).unwrap();
    assert_eq!(
        receipt
            .prompts
            .iter()
            .map(|prompt| prompt.id)
            .collect::<Vec<_>>(),
        [first, next]
    );
    expire_submitted(&mut queue, &mut terminal);
    let receipt = change(&mut queue, PromptAction::Withdraw { id: first }).unwrap();
    assert_eq!(receipt.prompts[0].state, PromptState::Queued);
    assert_eq!(receipt.prompts[0].id, next);
    assert!(
        matches!(change(&mut queue, PromptAction::Withdraw { id: first }), Err(error) if error.code == Code::Gone)
    );
    submit(&mut queue, &mut terminal, "last");
    queue.started_turn();
    assert!(queue.items.is_empty());
}

#[test]
fn enter_waits_until_a_start_screen_still_drawing_has_rested() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let mut terminal = Terminal::open(fixture.root());
    let mut queue = Queue::default();
    enqueue(&mut queue, "go");
    queue.drive(Some(&mut terminal.pty), 1, false, true, Link::default());
    for revision in 2..6 {
        queue.drive(
            Some(&mut terminal.pty),
            revision,
            false,
            true,
            Link::default(),
        );
        sleep(ANSWER_QUIET / 2);
        queue.drive(
            Some(&mut terminal.pty),
            revision,
            false,
            true,
            Link::default(),
        );
        assert_eq!(queue.items[0].state, PromptState::Sending);
    }
    sleep(ANSWER_QUIET);
    queue.drive(Some(&mut terminal.pty), 5, false, true, Link::default());
    assert_eq!(queue.items[0].state, PromptState::AwaitingConsumption);
    assert_eq!(terminal.line(), "received:go");
}

#[test]
fn enter_goes_anyway_to_a_terminal_that_never_answers_a_paste() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let mut terminal = Terminal::open(fixture.root());
    let mut queue = Queue::default();
    enqueue(&mut queue, "go");
    queue.drive(Some(&mut terminal.pty), 1, false, true, Link::default());
    sleep(ANSWER_QUIET * 2);
    queue.drive(Some(&mut terminal.pty), 1, false, true, Link::default());
    let Some(Delivery::Enter { deadline, .. }) = &mut queue.delivery else {
        panic!("a paste without an answer must wait before its Enter");
    };
    *deadline = Instant::now();
    queue.drive(Some(&mut terminal.pty), 1, false, true, Link::default());
    assert_eq!(queue.items[0].state, PromptState::AwaitingConsumption);
    assert_eq!(terminal.line(), "received:go");
}
