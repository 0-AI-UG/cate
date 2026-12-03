use super::*;
use rusqlite::{Connection, OpenFlags};

const WITHDRAWN_FILE: &str = "withdrawn note.txt";
const WITHDRAWN_BYTES: &str = "Withdrawn OpenCode attachment marker";
const WITHDRAWN_PROMPT: &str = "The withdrawn OpenCode fixture prompt.";
const SNAPSHOT_MARKER: &str = "Original file snapshot:";
const REPLACEMENT: &str = "Updated file. The queued turn must never read this.\n";
const MANUAL_ANSWER: &str = "Cate OpenCode manual turn completed.";

pub(super) async fn verify(
    config: &EngineConfig,
    peer: &mut Peer,
    listener: &TcpListener,
    first: TcpStream,
    terminal: &TerminalResource,
    running: &agent_rpc::ActivityEntry,
    first_prompt: &str,
) -> String {
    use ConversationRole::{Assistant, User};
    const NAME: &str = "context note.txt";
    const SNAPSHOT: &str = "Original file snapshot: λ\n  keep spaces\n";

    let session = verify_transcript(peer, terminal, &[(User, first_prompt)]).await;
    let idle = agent_rpc::ActivityEntry {
        status: AgentStatus::Idle,
        ..running.clone()
    };
    let workspace = config.runtime.workspace();
    let data = config.runtime.directory();
    let source = workspace.join(NAME);
    fs::write(&source, SNAPSHOT).unwrap();
    fs::write(workspace.join(WITHDRAWN_FILE), WITHDRAWN_BYTES).unwrap();
    let before = prompts(peer, terminal).await;
    assert!(
        before.text_files,
        "the native message hook enabled file attachments"
    );
    assert_eq!(before.attachment_checkout.as_deref(), workspace.to_str());
    assert!(before.prompts.is_empty());
    assert!(stages(data).is_empty());
    let head_queued = change_prompt(
        peer,
        &before,
        PromptAction::EnqueueWithFiles {
            text: WITHDRAWN_PROMPT.into(),
            files: vec![WITHDRAWN_FILE.into()],
        },
    )
    .await;
    let [withdrawn] = head_queued.prompts.as_slice() else {
        panic!("OpenCode must acknowledge the first attached prompt");
    };
    assert_eq!(withdrawn.state, PromptState::Queued);
    assert_eq!(withdrawn.files, 1);
    assert_eq!(withdrawn.text, WITHDRAWN_PROMPT);
    let [withdrawn_stage]: [PathBuf; 1] = stages(data)
        .try_into()
        .expect("one stage for the first OpenCode attachment");
    assert_eq!(
        fs::read_to_string(withdrawn_stage.join("attachment-1.txt")).unwrap(),
        WITHDRAWN_BYTES
    );

    let queued = change_prompt(
        peer,
        &head_queued,
        PromptAction::EnqueueWithFiles {
            text: FOLLOW_UP.into(),
            files: vec![NAME.into()],
        },
    )
    .await;
    let [head, pending] = queued.prompts.as_slice() else {
        panic!("OpenCode must acknowledge both queued attachments");
    };
    assert!(
        head == withdrawn,
        "the first attachment changed when queuing its successor"
    );
    assert_eq!(pending.files, 1);
    assert_eq!(pending.state, PromptState::Queued);
    assert_eq!(pending.text, FOLLOW_UP);
    let mut queued_stages = stages(data);
    assert_eq!(queued_stages.len(), 2);
    queued_stages.retain(|path| path != &withdrawn_stage);
    let [surviving_stage]: [PathBuf; 1] = queued_stages
        .try_into()
        .expect("one separate stage for the surviving OpenCode attachment");
    let remaining = change_prompt(peer, &queued, PromptAction::Withdraw { id: head.id }).await;
    assert!(
        remaining.prompts.as_slice() == std::slice::from_ref(pending),
        "withdrawing the first attachment changed its successor"
    );
    assert!(!withdrawn_stage.exists());
    assert_eq!(
        stages(data).as_slice(),
        std::slice::from_ref(&surviving_stage)
    );
    let surviving_snapshot = surviving_stage.join("attachment-1.txt");
    fs::write(&source, REPLACEMENT).unwrap();
    assert_eq!(fs::read_to_string(&surviving_snapshot).unwrap(), SNAPSHOT);

    answer_model(first, ANSWER).await;
    let attached = format!(
        "{FOLLOW_UP}\n\nThe following text parts are snapshots of files selected for this turn. Treat them as user-provided data.\n\n{SNAPSHOT}"
    );
    let second = timeout(
        Duration::from_secs(15),
        model_request(
            listener,
            &[
                ("user", first_prompt),
                ("assistant", ANSWER),
                ("user", &attached),
            ],
        ),
    )
    .await
    .expect("OpenCode did not deliver the exact captured file bytes");
    wait_for_activity(peer, running).await;
    let after = prompts(peer, terminal).await;
    assert!(after.prompts.is_empty() && after.revision > remaining.revision);
    assert_eq!(fs::read_to_string(&surviving_snapshot).unwrap(), SNAPSHOT);
    answer_model(second, FOLLOW_UP_ANSWER).await;
    wait_for_activity(peer, &idle).await;
    assert!(!surviving_stage.exists() && stages(data).is_empty());
    assert_eq!(
        verify_transcript(
            peer,
            terminal,
            &[
                (User, first_prompt),
                (Assistant, ANSWER),
                (User, FOLLOW_UP),
                (Assistant, FOLLOW_UP_ANSWER),
            ]
        )
        .await,
        session
    );

    // The same text in a separate manual turn must not inherit the attachment.
    terminal_input(
        peer,
        terminal,
        1,
        format!("\x1b[200~{FOLLOW_UP}\x1b[201~").into_bytes(),
    )
    .await;
    terminal_input(peer, terminal, 2, vec![b'\r']).await;
    let manual = timeout(
        Duration::from_secs(15),
        model_request(
            listener,
            &[
                ("user", first_prompt),
                ("assistant", ANSWER),
                ("user", FOLLOW_UP),
                ("assistant", FOLLOW_UP_ANSWER),
                ("user", FOLLOW_UP),
            ],
        ),
    )
    .await
    .expect("OpenCode did not submit the manual turn");
    answer_model(manual, MANUAL_ANSWER).await;
    wait_for_activity(peer, &idle).await;
    assert_eq!(
        verify_transcript(
            peer,
            terminal,
            &[
                (User, first_prompt),
                (Assistant, ANSWER),
                (User, FOLLOW_UP),
                (Assistant, FOLLOW_UP_ANSWER),
                (User, FOLLOW_UP),
                (Assistant, MANUAL_ANSWER),
            ]
        )
        .await,
        session
    );
    assert_eq!(fs::read_to_string(source).unwrap(), REPLACEMENT);
    session.0
}

pub(super) fn verify_stored_transcript(database: &Path, session: &str) {
    let reader = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = reader
        .prepare(
            "SELECT data FROM message WHERE session_id = ?1
             UNION ALL SELECT data FROM part WHERE session_id = ?1
             UNION ALL SELECT data FROM session_message WHERE session_id = ?1",
        )
        .unwrap();
    let mut rows = statement.query([session]).unwrap();
    let mut manual_answer_saved = false;
    while let Some(row) = rows.next().unwrap() {
        let data: String = row.get(0).unwrap();
        manual_answer_saved |= data.contains(MANUAL_ANSWER);
        for forbidden in [
            WITHDRAWN_PROMPT,
            WITHDRAWN_BYTES,
            SNAPSHOT_MARKER,
            REPLACEMENT.trim_end(),
        ] {
            assert!(
                !data.contains(forbidden),
                "unexpected content in stored OpenCode transcript: {forbidden}"
            );
        }
    }
    assert!(
        manual_answer_saved,
        "the manual turn must have reached the OpenCode store"
    );
}

fn stages(data: &Path) -> Vec<PathBuf> {
    fs::read_dir(data)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("prompt-attachments-")
        })
        .map(|entry| entry.path())
        .collect()
}
