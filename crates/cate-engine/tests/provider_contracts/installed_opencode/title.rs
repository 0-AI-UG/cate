use super::{retry_terminal, sleep, timeout};
use crate::{Peer, panel};
use cate_model::{
    AgentProvider, Batch, ClientId, DockId, EpochId, Operation, Panel, PanelKind, PlacementTarget,
    TERMINAL_DEFINITION, WindowId,
};
use cate_protocol::{
    DocumentMutation, DocumentSnapshot, OperationKey,
    agent_rpc::{ConversationPoll, ConversationUpdate, PollConversation},
    document_rpc::{self, DocumentRpcResult},
    external_api::TerminalResource,
};
use std::time::Duration;

pub(super) const NATIVE_TITLE: &str = "Fixture session λ";
const CUSTOM_CAPTION: &str = "My OpenCode terminal";

pub(super) async fn create_panel(peer: &mut Peer, epoch: &EpochId) {
    apply(
        peer,
        epoch,
        0,
        1,
        Operation::CreatePanel {
            id: panel(AgentProvider::OpenCode),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: TERMINAL_DEFINITION.default_title.into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        },
    )
    .await;
}

pub(super) async fn observe_and_pin_caption(peer: &mut Peer, terminal: &TerminalResource) {
    // Leave the provider's first model request held. The workspace document
    // has to receive the caption before any client asks for the conversation.
    let document = timeout(Duration::from_secs(8), async {
        loop {
            let document = snapshot(peer).await;
            let panel = &document.document.panels[&terminal.session.panel];
            if panel.title == NATIVE_TITLE {
                assert!(panel.allows_automatic_terminal_title());
                break document;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the pinned OpenCode title did not reach the terminal caption");
    assert_eq!(document.epoch, terminal.session.epoch);
    apply(
        peer,
        &document.epoch,
        document.sequence,
        2,
        Operation::SetTitle {
            id: terminal.session.panel.clone(),
            title: CUSTOM_CAPTION.into(),
        },
    )
    .await;
}

pub(super) async fn verify_conversation_title(
    peer: &mut Peer,
    terminal: &TerminalResource,
    session: &str,
    generation: u64,
) {
    let update = retry_terminal::<PollConversation>(
        peer,
        &ConversationPoll {
            terminal: terminal.clone(),
            after: None,
        },
        "observing the native title",
    )
    .await;
    let ConversationUpdate::Snapshot { snapshot: page, .. } = update else {
        panic!("initial OpenCode conversation observation must deliver a snapshot");
    };
    assert_eq!(page.provider_title.as_deref(), Some(NATIVE_TITLE));
    assert_eq!(&page.terminal, terminal);
    assert_eq!(page.provider, AgentProvider::OpenCode);
    assert_eq!(page.generation, generation);
    assert_eq!(page.page.as_ref().unwrap().provider_session, session);
    let document = snapshot(peer).await;
    let panel = &document.document.panels[&terminal.session.panel];
    assert_eq!(panel.title, CUSTOM_CAPTION);
    assert!(!panel.allows_automatic_terminal_title());
}

async fn snapshot(peer: &mut Peer) -> DocumentSnapshot {
    let DocumentRpcResult::Value(snapshot) = peer.call::<document_rpc::Snapshot>(&()).await else {
        panic!("expected one workspace document snapshot");
    };
    snapshot
}

async fn apply(peer: &mut Peer, epoch: &EpochId, base: u64, counter: u64, operation: Operation) {
    let result = peer
        .call::<document_rpc::Apply>(&DocumentMutation {
            epoch: epoch.clone(),
            base_sequence: base,
            key: OperationKey {
                client: ClientId::new("provider-contracts").unwrap(),
                counter,
            },
            batch: Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
        })
        .await;
    assert!(matches!(result, DocumentRpcResult::Value(_)), "{result:?}");
}
