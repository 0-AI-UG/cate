use super::*;
use cate_protocol::{
    file_rpc::search::{Poll, Search, SearchMode, Start},
    trust_rpc::TrustChange,
};

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

#[test]
fn uploaded_multichunk_binary_round_trips_bytes_and_sha256() {
    run(async {
        let (_fixture, config) = config();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let bytes: Vec<u8> = (0..251).cycle().take(600 * 1024).collect();
        let sha256: [u8; 32] = Sha256::digest(&bytes).into();
        let upload = ok::<rpc::PrepareImport>(
            &mut peer,
            &rpc::ImportFileRequest {
                operation: 1,
                destination: rpc::CreateEntryRequest {
                    parent: path("."),
                    name: path("blob.bin"),
                },
                observed: None,
                length: bytes.len() as u64,
                sha256,
            },
        )
        .await;
        assert_eq!(upload.descriptor.sha256, sha256);
        upload_file(&config, 1, &upload, &bytes).await.unwrap();
        assert_eq!(
            ok::<rpc::CommitImport>(&mut peer, &upload).await,
            path("blob.bin")
        );
        assert_eq!(
            fs::read(config.runtime.workspace().join("blob.bin")).unwrap(),
            bytes
        );
        let captured = peer
            .read_file(&request(1, "blob.bin", rpc::MAX_FILE_READ_BYTES))
            .await;
        assert_eq!(captured.descriptor.length, bytes.len() as u64);
        assert_eq!(captured.descriptor.sha256, sha256);
        assert_eq!(download(&config, 1, captured.clone()).await.unwrap(), bytes);
        assert!(peer.release(&captured).await);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
#[ignore = "gap: files-whitespace-search-no-op"]
fn whitespace_content_search_ends_without_matching_literal_whitespace() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("words.txt"), b"two words\n").unwrap();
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
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(1), false).await;
        let search = |id, query: &str| Start {
            search: id,
            request: Search {
                query: query.into(),
                mode: SearchMode::Content,
                case_sensitive: true,
                max_matches: 8,
                scope: None,
                excludes: Vec::new(),
                respect_ignore: true,
            },
        };
        async fn match_count(peer: &mut Peer, start: Start) -> u16 {
            let id = ok::<rpc::SearchStart>(peer, &start).await;
            let mut poll = Poll {
                search: id,
                after: 0,
            };
            loop {
                let batch = ok::<rpc::SearchPoll>(peer, &poll).await;
                poll.after = batch.next;
                if batch.done {
                    return batch.next;
                }
            }
        }
        assert_eq!(match_count(&mut peer, search(1, "words")).await, 1);
        let literal_whitespace_matches = match_count(&mut peer, search(2, " ")).await;
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            literal_whitespace_matches, 0,
            "blank input should complete without a literal whitespace match"
        );
    });
}
