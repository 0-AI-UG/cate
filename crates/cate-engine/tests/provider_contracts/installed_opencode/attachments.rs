use super::*;
use rusqlite::{Connection, OpenFlags};

const WITHDRAWN_FILE: &str = "withdrawn note.txt";
const WITHDRAWN_BYTES: &str = "Withdrawn OpenCode attachment marker";
const WITHDRAWN_PROMPT: &str = "The withdrawn OpenCode fixture prompt.";
const CONTENT: &str = "OpenCode attachment fixture content";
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

    let session = verify_transcript(peer, terminal, &[(User, first_prompt)]).await;
    let idle = agent_rpc::ActivityEntry {
        background: false,
        status: AgentStatus::Idle,
        ..running.clone()
    };
    let workspace = config.runtime.workspace();
    let source = workspace.join(NAME);
    fs::write(&source, CONTENT).unwrap();
    fs::write(workspace.join(WITHDRAWN_FILE), WITHDRAWN_BYTES).unwrap();
    let before = prompts(peer, terminal).await;
    assert!(
        before.text_files,
        "the native message hook enabled file attachments"
    );
    assert_eq!(before.attachment_checkout.as_deref(), workspace.to_str());
    assert!(before.prompts.is_empty());
    let head_queued = change_prompt(
        peer,
        &before,
        PromptAction::EnqueueWithFiles {
            text: WITHDRAWN_PROMPT.into(),
            files: vec![WITHDRAWN_FILE.into()],
            now: false,
        },
    )
    .await;
    let [withdrawn] = head_queued.prompts.as_slice() else {
        panic!("OpenCode must acknowledge the first attached prompt");
    };
    assert_eq!(withdrawn.state, PromptState::Queued);
    assert_eq!(withdrawn.files, 1);
    assert_eq!(withdrawn.text, WITHDRAWN_PROMPT);
    let queued = change_prompt(
        peer,
        &head_queued,
        PromptAction::EnqueueWithFiles {
            text: FOLLOW_UP.into(),
            files: vec![NAME.into()],
            now: false,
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
    let remaining = change_prompt(peer, &queued, PromptAction::Withdraw { id: head.id }).await;
    assert!(
        remaining.prompts.as_slice() == std::slice::from_ref(pending),
        "withdrawing the first attachment changed its successor"
    );
    answer_model(first, ANSWER).await;
    let context = format!("Files attached to this prompt:\n- {}", source.display());
    let (second, request) = timeout(
        Duration::from_secs(15),
        receive_model_request(listener, true),
    )
    .await
    .expect("OpenCode did not start the queued turn");
    assert_text_messages(
        &request,
        &[
            ("user", first_prompt),
            ("assistant", ANSWER),
            ("user", FOLLOW_UP),
        ],
    );
    assert!(
        system_text(&request).contains(&context),
        "OpenCode did not receive the attachment path"
    );
    wait_for_activity(peer, running).await;
    let after = prompts(peer, terminal).await;
    assert!(after.prompts.is_empty() && after.revision > remaining.revision);
    answer_model(second, FOLLOW_UP_ANSWER).await;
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
    let (manual, request) = timeout(
        Duration::from_secs(15),
        receive_model_request(listener, true),
    )
    .await
    .expect("OpenCode did not submit the manual turn");
    assert_text_messages(
        &request,
        &[
            ("user", first_prompt),
            ("assistant", ANSWER),
            ("user", FOLLOW_UP),
            ("assistant", FOLLOW_UP_ANSWER),
            ("user", FOLLOW_UP),
        ],
    );
    assert!(!system_text(&request).contains("Files attached to this prompt"));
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
        for forbidden in [WITHDRAWN_PROMPT, WITHDRAWN_BYTES, CONTENT] {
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

fn system_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "system")
        .filter_map(|message| message["content"].as_str())
        .collect()
}
