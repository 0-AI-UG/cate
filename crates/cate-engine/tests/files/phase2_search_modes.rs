use super::*;
use cate_protocol::{
    RpcError,
    file_rpc::search::{MAX_STREAMED_MATCHES, Poll, Search, SearchMatch, SearchMode, Start},
    trust_rpc::TrustChange,
};
use serde_json::{Value, json};

async fn trusted_search_runtime(config: &EngineConfig) -> cate_engine::LocalRuntime {
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    runtime
}

async fn content_search(
    peer: &mut Peer,
    id: u64,
    query: &str,
    option: Option<(&str, Value)>,
) -> Result<Vec<SearchMatch>, RpcError> {
    let start = Start {
        search: id,
        request: Search {
            query: query.into(),
            mode: SearchMode::Content,
            case_sensitive: true,
            max_matches: 10,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        },
    };
    let response = if let Some((key, value)) = option {
        // The current typed client cannot express the requested legacy option.
        // Keep the framing, admission and dispatch identical to a normal start.
        peer.next += 1;
        let mut message = rpc::SearchStart::request(peer.next, &start).unwrap();
        let Message::Request { ref mut params, .. } = message else {
            unreachable!("SearchStart::request creates a request envelope");
        };
        params["request"]
            .as_object_mut()
            .unwrap()
            .insert(key.into(), value);
        peer.write.enqueue(&Frame::Control(message)).unwrap();
        peer.write.flush().await.unwrap();
        let (response_id, response) = peer.receive().await;
        assert_eq!(response_id, peer.next);
        response
    } else {
        peer.call::<rpc::SearchStart>(&start).await
    };
    match response {
        Reply::Ok(value) => assert_eq!(rpc::SearchStart::decode_output(value).unwrap(), id),
        Reply::Error(error) => return Err(error),
    }

    let mut rows = Vec::new();
    let mut after = 0;
    loop {
        let response = peer
            .call::<rpc::SearchPoll>(&Poll { search: id, after })
            .await;
        let batch = match response {
            Reply::Ok(value) => rpc::SearchPoll::decode_output(value).unwrap(),
            Reply::Error(error) => return Err(error),
        };
        assert_eq!(batch.search, id);
        assert!(!batch.truncated || batch.next == MAX_STREAMED_MATCHES);
        after = batch.next;
        rows.extend(batch.matches);
        if batch.done {
            return Ok(rows);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[test]
fn live_content_search_reports_unclosed_pattern_as_a_regex_error() {
    run(async {
        let (_fixture, config) = config();
        fs::write(
            config.runtime.workspace().join("query.ts"),
            "prefix (unclosed\n",
        )
        .unwrap();
        let (stop, task) = serve(trusted_search_runtime(&config).await);
        let mut peer = Peer::open(&config, Some(93), false).await;
        let literal = content_search(&mut peer, 1, "(unclosed", None)
            .await
            .unwrap();
        assert_eq!(literal.len(), 1);
        let matched = literal[0].content.as_ref().unwrap();
        assert_eq!(matched.line, 1);
        assert_eq!(
            &matched.snippet[usize::from(matched.match_start)..usize::from(matched.match_end)],
            "(unclosed"
        );
        let regex = content_search(&mut peer, 2, "(unclosed", Some(("isRegex", json!(true)))).await;
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let error = regex.expect_err("an unclosed regular expression cannot complete successfully");
        assert_eq!(error.code, RpcErrorCode::InvalidRequest);
        let message = error.message.to_lowercase();
        assert!(
            message.contains("regex") || message.contains("regular expression"),
            "expected a regular-expression syntax diagnostic, observed {error:?}"
        );
    });
}

#[test]
fn live_content_search_whole_word_keeps_only_the_exact_token() {
    run(async {
        let (_fixture, config) = config();
        fs::write(
            config.runtime.workspace().join("words.ts"),
            "use\nuseState\nreuse\n",
        )
        .unwrap();
        let (stop, task) = serve(trusted_search_runtime(&config).await);
        let mut peer = Peer::open(&config, Some(94), false).await;
        let lines = |rows: Vec<SearchMatch>| {
            rows.into_iter()
                .map(|row| row.content.unwrap().line)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            lines(content_search(&mut peer, 1, "use", None).await.unwrap()),
            [1, 2, 3]
        );
        let exact = content_search(&mut peer, 2, "use", Some(("wholeWord", json!(true)))).await;
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        assert_eq!(
            lines(exact.expect("whole-word content search was rejected")),
            [1]
        );
    });
}

#[test]
fn live_content_search_include_glob_keeps_only_tsx_results() {
    use std::collections::BTreeSet;

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/state.ts"), "useState(1)\n").unwrap();
        fs::write(root.join("src/view.tsx"), "useState(2)\n").unwrap();
        let (stop, task) = serve(trusted_search_runtime(&config).await);
        let mut peer = Peer::open(&config, Some(95), false).await;
        let paths = |rows: Vec<SearchMatch>| {
            rows.into_iter()
                .map(|row| row.path)
                .collect::<BTreeSet<_>>()
        };
        let ts = FilePath::UnixBytes(b"src/state.ts".to_vec());
        let tsx = FilePath::UnixBytes(b"src/view.tsx".to_vec());
        assert_eq!(
            paths(
                content_search(&mut peer, 1, "useState", None)
                    .await
                    .unwrap()
            ),
            [ts, tsx.clone()].into()
        );
        let included = content_search(
            &mut peer,
            2,
            "useState",
            Some(("includes", json!(["*.tsx"]))),
        )
        .await;
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        assert_eq!(
            paths(included.expect("content search with an include glob was rejected")),
            [tsx].into()
        );
    });
}

#[test]
fn live_content_search_streams_two_thousand_matches_and_stops() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        // Beyond one file's and one batch's earlier limits.
        let line = format!("useState {}\n", "x".repeat(600));
        fs::write(root.join("long.ts"), line.repeat(1500)).unwrap();
        fs::write(root.join("short.ts"), "useState\n".repeat(1500)).unwrap();
        let (stop, task) = serve(trusted_search_runtime(&config).await);
        let mut peer = Peer::open(&config, Some(96), false).await;
        let rows = content_search(
            &mut peer,
            1,
            "useState",
            Some(("maxMatches", json!(MAX_STREAMED_MATCHES))),
        )
        .await
        .unwrap();
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        assert_eq!(rows.len(), usize::from(MAX_STREAMED_MATCHES));
        let lines = |file: &[u8]| {
            let path = FilePath::UnixBytes(file.to_vec());
            rows.iter()
                .filter(|row| row.path == path)
                .map(|row| row.content.as_ref().unwrap().line)
                .collect::<Vec<_>>()
        };
        let (long, short) = (lines(b"long.ts"), lines(b"short.ts"));
        assert_eq!(long.len() + short.len(), rows.len());
        for lines in [long, short] {
            assert!(lines.iter().copied().eq(1..=lines.len() as u32));
        }
    });
}
