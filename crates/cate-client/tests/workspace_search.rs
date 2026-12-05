use cate_client::{
    WorkspaceSearchAttachment, WorkspaceSearchConnection as Core,
    WorkspaceSearchFailure as Failure, WorkspaceSearchIds, WorkspaceSearchIssue as Issue,
};
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{
        self as rpc, FileEntryKind, FilePath,
        search::{Batch, ContentMatch, Search, SearchMatch, SearchMode},
    },
};

fn query() -> Search {
    Search {
        query: "é".into(),
        mode: SearchMode::Content,
        case_sensitive: true,
        max_matches: 4,
        scope: Some(FilePath::Utf8("src".into())),
        excludes: vec!["target".into()],
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    }
}

fn next(core: &mut Core) -> (u64, rpc::Call) {
    let mut effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    let Message::Request { id, method, params } = effects.pop().unwrap().message else {
        panic!("expected a search request");
    };
    (id, rpc::Call::decode(&method, params).unwrap())
}

fn receive(core: &mut Core, attachment: WorkspaceSearchAttachment, id: u64, reply: Reply) {
    core.receive(attachment, Message::Response { id, reply })
        .unwrap();
}

fn row(line: u32) -> SearchMatch {
    SearchMatch {
        path: FilePath::UnixBytes(b"src/raw-\xff.txt".to_vec()),
        kind: FileEntryKind::File,
        content: Some(ContentMatch {
            line,
            snippet: "éx".into(),
            snippet_start: 0,
            match_start: 0,
            match_end: 2,
        }),
    }
}

fn start(
    core: &mut Core,
    ids: &mut WorkspaceSearchIds,
    attachment: WorkspaceSearchAttachment,
) -> u64 {
    core.search(ids, query()).unwrap();
    let (rpc, call) = next(core);
    let rpc::Call::SearchStart(start) = call else {
        panic!("expected search start");
    };
    assert_eq!(start.request, query());
    receive(
        core,
        attachment,
        rpc,
        rpc::SearchStart::reply(&start.search).unwrap(),
    );
    start.search
}

fn poll(core: &mut Core, search: u64, after: u16) -> u64 {
    let (rpc, call) = next(core);
    assert!(
        matches!(call, rpc::Call::SearchPoll(poll) if poll.search == search && poll.after == after)
    );
    rpc
}

#[test]
fn search_stream_backpressures_rows_and_retires_the_final_page() {
    let mut core = Core::default();
    let mut ids = WorkspaceSearchIds::default();
    let attachment = core.attach().unwrap();
    let search = start(&mut core, &mut ids, attachment);
    let rpc = poll(&mut core, search, 0);
    let idle = Batch {
        search,
        next: 0,
        matches: vec![],
        done: false,
        truncated: false,
    };
    receive(
        &mut core,
        attachment,
        rpc,
        rpc::SearchPoll::reply(&idle).unwrap(),
    );
    assert!(core.take_update().is_none());

    let rpc = poll(&mut core, search, 0);
    let first = Batch {
        next: 1,
        matches: vec![row(1)],
        ..idle
    };
    receive(
        &mut core,
        attachment,
        rpc,
        rpc::SearchPoll::reply(&first).unwrap(),
    );
    assert!(core.take_requests().unwrap().is_empty());
    assert_eq!(core.take_update().unwrap().result.unwrap(), first);
    let rpc = poll(&mut core, search, 1);
    let final_batch = Batch {
        next: 2,
        matches: vec![row(2)],
        done: true,
        truncated: true,
        ..first
    };
    receive(
        &mut core,
        attachment,
        rpc,
        rpc::SearchPoll::reply(&final_batch).unwrap(),
    );
    assert_eq!(core.take_update().unwrap().result.unwrap(), final_batch);
    let (rpc, call) = next(&mut core);
    assert!(matches!(call, rpc::Call::SearchCancel(cancel) if cancel.search == search));
    receive(
        &mut core,
        attachment,
        rpc,
        rpc::SearchCancel::reply(&true).unwrap(),
    );
    assert!(core.take_requests().unwrap().is_empty());
}

#[test]
fn empty_search_poll_preserves_the_displayed_page_without_publishing_an_update() {
    let mut core = Core::default();
    let mut ids = WorkspaceSearchIds::default();
    let attachment = core.attach().unwrap();
    let search = start(&mut core, &mut ids, attachment);
    let first = Batch {
        search,
        next: 1,
        matches: vec![row(7)],
        done: false,
        truncated: false,
    };
    let rpc = poll(&mut core, search, 0);
    receive(
        &mut core,
        attachment,
        rpc,
        rpc::SearchPoll::reply(&first).unwrap(),
    );
    assert_eq!(core.take_update().unwrap().result.unwrap(), first);

    let rpc = poll(&mut core, search, 1);
    let idle = Batch {
        matches: Vec::new(),
        ..first.clone()
    };
    receive(
        &mut core,
        attachment,
        rpc,
        rpc::SearchPoll::reply(&idle).unwrap(),
    );
    assert!(core.take_update().is_none());

    let rpc = poll(&mut core, search, 1);
    let second = Batch {
        next: 2,
        matches: vec![row(11)],
        done: true,
        ..first
    };
    receive(
        &mut core,
        attachment,
        rpc,
        rpc::SearchPoll::reply(&second).unwrap(),
    );
    assert_eq!(core.take_update().unwrap().result.unwrap(), second);
}

#[test]
fn replayed_search_page_cannot_replace_the_first_file_or_block_a_new_file() {
    let mut core = Core::default();
    let mut ids = WorkspaceSearchIds::default();
    let attachment = core.attach().unwrap();
    let search = start(&mut core, &mut ids, attachment);
    let first_rpc = poll(&mut core, search, 0);
    let first = Batch {
        search,
        next: 1,
        matches: vec![row(7)],
        done: false,
        truncated: false,
    };
    receive(
        &mut core,
        attachment,
        first_rpc,
        rpc::SearchPoll::reply(&first).unwrap(),
    );
    assert_eq!(core.take_update().unwrap().result.unwrap(), first);

    let next_rpc = poll(&mut core, search, 1);
    let replay = Batch {
        next: 2,
        matches: vec![row(11), row(23)],
        ..first.clone()
    };
    receive(
        &mut core,
        attachment,
        first_rpc,
        rpc::SearchPoll::reply(&replay).unwrap(),
    );
    assert!(core.take_update().is_none());

    let second = Batch {
        next: 2,
        matches: vec![SearchMatch {
            path: FilePath::Utf8("src/other.txt".into()),
            ..row(5)
        }],
        done: true,
        ..first
    };
    receive(
        &mut core,
        attachment,
        next_rpc,
        rpc::SearchPoll::reply(&second).unwrap(),
    );
    assert_eq!(core.take_update().unwrap().result.unwrap(), second);
}

#[test]
fn replacement_and_reconnect_fence_old_result_generations() {
    let mut core = Core::default();
    let mut ids = WorkspaceSearchIds::default();
    let attachment = core.attach().unwrap();
    let original = start(&mut core, &mut ids, attachment);
    let old_poll = poll(&mut core, original, 0);
    for _ in 0..100 {
        core.search(&mut ids, query()).unwrap();
        assert!(core.cancel());
    }
    let replacement = core.search(&mut ids, query()).unwrap();
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0].message, Message::Cancel { id } if id == old_poll));
    let Message::Request {
        id,
        ref method,
        ref params,
    } = effects[1].message
    else {
        panic!("expected stream cancellation");
    };
    assert!(
        matches!(rpc::Call::decode(method, params.clone()).unwrap(), rpc::Call::SearchCancel(cancel) if cancel.search == original)
    );
    receive(
        &mut core,
        attachment,
        old_poll,
        rpc::SearchPoll::reply(&Batch {
            search: original,
            next: 1,
            matches: vec![row(1)],
            done: true,
            truncated: false,
        })
        .unwrap(),
    );
    assert!(core.take_update().is_none());
    receive(
        &mut core,
        attachment,
        id,
        rpc::SearchCancel::reply(&true).unwrap(),
    );
    let (new_rpc, call) = next(&mut core);
    let rpc::Call::SearchStart(new_start) = call else {
        panic!("expected start")
    };
    assert!(new_start.search > original);

    let current = core.attach().unwrap();
    assert_ne!(attachment, current);
    receive(
        &mut core,
        attachment,
        new_rpc,
        rpc::SearchStart::reply(&new_start.search).unwrap(),
    );
    let update = core.take_update().unwrap();
    assert_eq!(update.search, replacement);
    assert_eq!(update.attachment, attachment);
    assert!(matches!(update.result, Err(Failure::Disconnected)));
    assert!(core.take_requests().unwrap().is_empty());
    assert!(start(&mut core, &mut ids, current) > new_start.search);
}

#[test]
fn search_distinguishes_remote_denials_and_retries_poll_at_the_same_offset() {
    let mut core = Core::default();
    let mut ids = WorkspaceSearchIds::default();
    assert_eq!(core.search(&mut ids, query()), Err(Issue::NotConnected));
    let attachment = core.attach().unwrap();
    let search = start(&mut core, &mut ids, attachment);
    let rpc = poll(&mut core, search, 0);
    core.request_expired(attachment, rpc).unwrap();
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0].message, Message::Cancel { id } if id == rpc));
    let Message::Request {
        id: retry,
        ref method,
        ref params,
    } = effects[1].message
    else {
        panic!("expected poll retry");
    };
    assert!(
        matches!(rpc::Call::decode(method, params.clone()).unwrap(), rpc::Call::SearchPoll(poll) if poll.search == search && poll.after == 0)
    );
    let denial = RpcError {
        code: RpcErrorCode::Unauthorized,
        message: "search denied".into(),
    };
    receive(&mut core, attachment, retry, Reply::Error(denial.clone()));
    assert!(
        matches!(core.take_update().unwrap().result, Err(Failure::Remote(error)) if error == denial)
    );
    let (_, call) = next(&mut core);
    assert!(matches!(call, rpc::Call::SearchCancel(cancel) if cancel.search == search));
}

#[test]
fn search_rejects_malformed_rows_before_publication() {
    let mut core = Core::default();
    let mut ids = WorkspaceSearchIds::default();
    let attachment = core.attach().unwrap();
    let mut wrong_scope = row(1);
    wrong_scope.path = FilePath::UnixBytes(b"src-other/raw-\xff.txt".to_vec());
    let mut wrong_offset = row(1);
    wrong_offset.content.as_mut().unwrap().match_start = 1;
    for row in [wrong_scope, wrong_offset] {
        let search = start(&mut core, &mut ids, attachment);
        let rpc = poll(&mut core, search, 0);
        let message = Message::Response {
            id: rpc,
            reply: rpc::SearchPoll::reply(&Batch {
                search,
                next: 1,
                matches: vec![row],
                done: true,
                truncated: false,
            })
            .unwrap(),
        };
        assert_eq!(
            core.receive(attachment, message),
            Err(Issue::MalformedReply)
        );
        assert!(core.take_update().is_none());
        let (rpc, call) = next(&mut core);
        assert!(matches!(call, rpc::Call::SearchCancel(cancel) if cancel.search == search));
        receive(
            &mut core,
            attachment,
            rpc,
            rpc::SearchCancel::reply(&true).unwrap(),
        );
    }
}

#[test]
fn search_range_bounds_preserve_valid_previously_published_text() {
    for (start_offset, end_offset) in [(0, 999), (999, 1000)] {
        let mut core = Core::default();
        let mut ids = WorkspaceSearchIds::default();
        let attachment = core.attach().unwrap();
        let search = start(&mut core, &mut ids, attachment);
        let rpc = poll(&mut core, search, 0);
        let valid = row(10);
        let prefix = Batch {
            search,
            next: 1,
            matches: vec![valid.clone()],
            done: false,
            truncated: false,
        };
        receive(
            &mut core,
            attachment,
            rpc,
            rpc::SearchPoll::reply(&prefix).unwrap(),
        );
        let published = core.take_update().unwrap().result.unwrap();

        let mut outside_bounds = row(11);
        let content = outside_bounds.content.as_mut().unwrap();
        content.match_start = start_offset;
        content.match_end = end_offset;
        let rpc = poll(&mut core, search, 1);
        let reply = rpc::SearchPoll::reply(&Batch {
            next: 2,
            matches: vec![outside_bounds],
            done: true,
            ..prefix
        })
        .unwrap();
        assert_eq!(
            core.receive(attachment, Message::Response { id: rpc, reply }),
            Err(Issue::MalformedReply)
        );
        assert!(core.take_update().is_none());
        assert_eq!(published.matches, [valid]);
        assert_eq!(published.matches[0].content.as_ref().unwrap().snippet, "éx");
    }
}

#[test]
#[ignore = "gap: workspace-search-context-lines"]
fn search_context_rows_are_published_without_highlight_ranges() {
    let mut core = Core::default();
    let mut ids = WorkspaceSearchIds::default();
    let attachment = core.attach().unwrap();
    let search = start(&mut core, &mut ids, attachment);
    let rpc = poll(&mut core, search, 0);
    let context = |line, text: &str| {
        let mut hit = row(line);
        let content = hit.content.as_mut().unwrap();
        content.snippet = text.into();
        content.match_end = 0;
        hit
    };
    let expected = Batch {
        search,
        next: 3,
        matches: vec![context(9, "before"), row(10), context(11, "after")],
        done: true,
        truncated: false,
    };

    assert_eq!(
        core.receive(
            attachment,
            Message::Response {
                id: rpc,
                reply: rpc::SearchPoll::reply(&expected).unwrap(),
            },
        ),
        Ok(())
    );
    assert_eq!(core.take_update().unwrap().result.unwrap(), expected);
}
