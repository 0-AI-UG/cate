use cate_client::{
    WorkspaceSearchAttachment, WorkspaceSearchConnection, WorkspaceSearchId, WorkspaceSearchIds,
};
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{
        self as rpc,
        search::{Search, SearchMode},
    },
};
use serde_json::json;

fn next(connection: &mut WorkspaceSearchConnection) -> (u64, rpc::Call) {
    let messages = connection.take_requests().unwrap();
    let [message] = messages.as_slice() else {
        panic!("one search RPC must be ready");
    };
    let Message::Request { id, method, params } = &message.message else {
        panic!("the search effect must submit a request");
    };
    (*id, rpc::Call::decode(method, params.clone()).unwrap())
}

fn start(
    connection: &mut WorkspaceSearchConnection,
    ids: &mut WorkspaceSearchIds,
    attachment: WorkspaceSearchAttachment,
    search: &str,
) -> (WorkspaceSearchId, u64, u64) {
    let owner = connection
        .search(
            ids,
            Search {
                query: search.into(),
                mode: SearchMode::Content,
                case_sensitive: true,
                max_matches: 8,
                scope: None,
                excludes: Vec::new(),
                respect_ignore: true,
                is_regex: false,
                whole_word: false,
                includes: Vec::new(),
            },
        )
        .unwrap();
    let (rpc, call) = next(connection);
    let rpc::Call::SearchStart(request) = call else {
        panic!("search must start before polling");
    };
    connection
        .receive(
            attachment,
            Message::Response {
                id: rpc,
                reply: rpc::SearchStart::reply(&request.search).unwrap(),
            },
        )
        .unwrap();

    let (rpc, call) = next(connection);
    assert!(matches!(call, rpc::Call::SearchPoll(poll)
        if poll.search == request.search && poll.after == 0));
    (owner, request.search, rpc)
}

#[test]
#[ignore = "gap: files-search-terminal-truncation-and-error"]
fn active_search_completion_preserves_both_truncation_and_terminal_error() {
    let mut connection = WorkspaceSearchConnection::default();
    let mut ids = WorkspaceSearchIds::default();
    let attachment = connection.attach().unwrap();
    let (_, old_search, old_poll) = start(&mut connection, &mut ids, attachment, "stale");
    assert!(connection.cancel());
    let messages = connection.take_requests().unwrap();
    assert!(messages.iter().any(|effect| matches!(
        effect.message,
        Message::Cancel { id } if id == old_poll
    )));
    let cancel_request = messages
        .iter()
        .find_map(|effect| match &effect.message {
            Message::Request { id, method, params }
                if matches!(
                    rpc::Call::decode(method, params.clone()).unwrap(),
                    rpc::Call::SearchCancel(cancel) if cancel.search == old_search
                ) =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("retiring a search must queue its server cancellation");
    connection
        .receive(
            attachment,
            Message::Response {
                id: cancel_request,
                reply: rpc::SearchCancel::reply(&true).unwrap(),
            },
        )
        .unwrap();

    let (owner, current, poll) = start(&mut connection, &mut ids, attachment, "current");
    let retired_error = RpcError {
        code: RpcErrorCode::InvalidRequest,
        message: "old failure".into(),
    };
    connection
        .receive(
            attachment,
            Message::Response {
                id: old_poll,
                reply: Reply::Error(retired_error),
            },
        )
        .unwrap();
    assert!(
        connection.take_update().is_none(),
        "old completion must not publish"
    );

    let terminal_error = "bad regex";
    connection
        .receive(
            attachment,
            Message::Response {
                id: poll,
                reply: Reply::Ok(json!({
                    "search": current,
                    "next": 0,
                    "matches": [],
                    "done": true,
                    "truncated": true,
                    "error": terminal_error,
                })),
            },
        )
        .expect(
            "the active search reply must admit a terminal error alongside its truncation flag",
        );
    let update = connection
        .take_update()
        .expect("the current completion must publish");
    assert_eq!(update.search, owner);
    let completion = update
        .result
        .expect("completion must preserve the terminal batch");
    assert!(completion.done && completion.truncated);
    assert_eq!(
        serde_json::to_value(completion).unwrap()["error"],
        terminal_error
    );
}
