use std::io::{self, Cursor, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use embedder_traits::WebResourceResponse;
use http::{HeaderMap, HeaderValue, header};
use net::connector::CACertificates;
use net::embedder::{NetToEmbedderMsg, WebResourceReply};
use net::protocols::ProtocolRegistry;
use net::pull_body::{MAX_PULL_BYTES, PullBody};
use net::resource_thread::new_core_resource_thread;
use net_traits::blob_url_store::UrlWithBlobClaim;
use net_traits::request::{Referrer, RequestBuilder, RequestId};
use net_traits::{
    CoreResourceMsg, CoreResourceThread, FetchResponseMsg, NetworkError, PullBodyCommand,
    cancel_async_fetch, fetch_async_with_pull,
};
use profile_traits::mem::ProfilerChan as MemProfilerChan;
use profile_traits::time::ProfilerChan;
use servo_base::generic_channel::{self, GenericCallback};
use servo_url::ServoUrl;
use tokio::sync::{mpsc as messages, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

struct Fetch {
    events: messages::UnboundedReceiver<FetchResponseMsg>,
    resource_thread: CoreResourceThread,
    request_id: RequestId,
    embedder: JoinHandle<()>,
}

fn fetch(source: impl Read + Send + 'static, length: u64, header_length: u64) -> Fetch {
    let _ = net::test_util::create_generic_embedder_proxy::<NetToEmbedderMsg>();
    let (proxy, requests) = super::create_generic_embedder_proxy_and_receiver();
    let url = ServoUrl::parse("https://pull-fetch.invalid/document.pdf").unwrap();
    let request = RequestBuilder::new(
        None,
        UrlWithBlobClaim::new(url.clone(), None),
        Referrer::NoReferrer,
    )
    .origin(url.origin())
    .policy_container(Default::default());
    let request_id = request.id;
    let embedder = tokio::task::spawn_blocking(move || {
        let NetToEmbedderMsg::WebResourceRequested(_, request, reply) =
            requests.recv_timeout(WAIT).unwrap()
        else {
            panic!("expected a resource request");
        };
        assert_eq!(request.url.as_url(), url.as_url());
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(header_length));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/pdf"),
        );
        assert!(
            reply
                .send(WebResourceReply::Pull {
                    headers: WebResourceResponse::new(request.url.into_url()).headers(headers),
                    body: PullBody::new(source, length),
                })
                .is_ok()
        );
    });
    let (event_tx, events) = messages::unbounded_channel();
    let (time, _time_events) = generic_channel::channel().unwrap();
    let (memory, _memory_events) = generic_channel::channel().unwrap();
    let (resource_thread, _private_thread) = new_core_resource_thread(
        None,
        ProfilerChan(Some(time)),
        MemProfilerChan(memory),
        proxy,
        None,
        CACertificates::Default,
        false,
        Arc::new(ProtocolRegistry::default()),
    );
    fetch_async_with_pull(
        &resource_thread,
        request,
        Box::new(move |event| {
            let _ = event_tx.send(event);
        }),
    );
    Fetch {
        events,
        resource_thread,
        request_id,
        embedder,
    }
}

async fn receive(events: &mut messages::UnboundedReceiver<FetchResponseMsg>) -> FetchResponseMsg {
    timeout(WAIT, events.recv()).await.unwrap().unwrap()
}

async fn finish(mut fetch: Fetch) -> Result<(), NetworkError> {
    let FetchResponseMsg::ProcessResponseEOF(_, outcome, _) = receive(&mut fetch.events).await
    else {
        panic!("expected the single terminal Fetch callback");
    };
    timeout(WAIT, fetch.embedder).await.unwrap().unwrap();
    assert!(timeout(WAIT, fetch.events.recv()).await.unwrap().is_none());
    let (done, receipt) = generic_channel::oneshot().unwrap();
    fetch
        .resource_thread
        .send(CoreResourceMsg::Exit(done))
        .unwrap();
    timeout(
        WAIT,
        tokio::task::spawn_blocking(move || receipt.recv().unwrap()),
    )
    .await
    .unwrap()
    .unwrap();
    outcome
}

async fn demand(fetch: &mut Fetch) -> GenericCallback<PullBodyCommand> {
    let FetchResponseMsg::ProcessResponse(id, Ok(metadata)) = receive(&mut fetch.events).await
    else {
        panic!("expected an accepted Fetch response with demand endpoint");
    };
    assert_eq!(id, fetch.request_id);
    metadata
        .metadata()
        .body_demand
        .clone()
        .expect("accepted pull endpoint")
}

struct Source {
    bytes: Cursor<Vec<u8>>,
    read: Arc<AtomicUsize>,
    gate: Option<(oneshot::Sender<()>, Receiver<()>)>,
    closed: Option<oneshot::Sender<()>>,
}

impl Read for Source {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if let Some((started, gate)) = self.gate.take() {
            started.send(()).unwrap();
            gate.recv_timeout(WAIT).map_err(io::Error::other)?;
        }
        let count = self.bytes.read(output)?;
        self.read.fetch_add(count, Ordering::Relaxed);
        Ok(count)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(sender) = self.closed.take() {
            let _ = sender.send(());
        }
    }
}

#[tokio::test]
async fn pull_fetch_delivers_one_chunk_per_callback_and_eof_after_exact_length() {
    let data = [vec![b'x'; MAX_PULL_BYTES], b"end".to_vec()].concat();
    let length = data.len() as u64;
    let read = Arc::new(AtomicUsize::new(0));
    let mut fetch = fetch(
        Source {
            bytes: Cursor::new(data.clone()),
            read: read.clone(),
            gate: None,
            closed: None,
        },
        length,
        length,
    );
    let credit = demand(&mut fetch).await;
    assert_eq!(read.load(Ordering::Relaxed), 0);
    credit.send(PullBodyCommand::Pull).unwrap();
    let FetchResponseMsg::ProcessResponseChunk(_, chunk) = receive(&mut fetch.events).await else {
        panic!("expected the first credited chunk");
    };
    assert_eq!(chunk.as_ref(), &data[..MAX_PULL_BYTES]);
    assert_eq!(read.load(Ordering::Relaxed), MAX_PULL_BYTES);
    assert!(matches!(
        fetch.events.try_recv(),
        Err(messages::error::TryRecvError::Empty)
    ));
    credit.send(PullBodyCommand::Pull).unwrap();
    let FetchResponseMsg::ProcessResponseChunk(_, tail) = receive(&mut fetch.events).await else {
        panic!("expected the second credited chunk");
    };
    assert_eq!(tail.as_ref(), b"end");
    assert_eq!(finish(fetch).await, Ok(()));
}

#[tokio::test]
async fn pull_fetch_cancellation_and_duplicate_demands_retire_an_outstanding_read() {
    for command in [
        Some(PullBodyCommand::Cancel),
        Some(PullBodyCommand::Pull),
        None,
    ] {
        let read = Arc::new(AtomicUsize::new(0));
        let (started, waiting) = oneshot::channel();
        let (permit, gate) = mpsc::channel();
        let (closed, closure) = oneshot::channel();
        let mut active = fetch(
            Source {
                bytes: Cursor::new(vec![b'x'; MAX_PULL_BYTES + 3]),
                read: read.clone(),
                gate: Some((started, gate)),
                closed: Some(closed),
            },
            (MAX_PULL_BYTES + 3) as u64,
            (MAX_PULL_BYTES + 3) as u64,
        );
        let credit = demand(&mut active).await;
        credit.send(PullBodyCommand::Pull).unwrap();
        timeout(WAIT, waiting).await.unwrap().unwrap();

        // A different real Fetch completes while this read is stalled.
        let mut other = fetch(&b"ok"[..], 2, 2);
        let other_demand = demand(&mut other).await;
        other_demand.send(PullBodyCommand::Pull).unwrap();
        assert!(
            matches!(receive(&mut other.events).await, FetchResponseMsg::ProcessResponseChunk(_, chunk) if chunk.as_ref() == b"ok")
        );
        assert_eq!(finish(other).await, Ok(()));

        if let Some(command) = command {
            credit.send(command).unwrap();
        } else {
            cancel_async_fetch(vec![active.request_id], &active.resource_thread);
        }
        assert_eq!(finish(active).await, Err(NetworkError::LoadCancelled));
        assert_eq!(read.load(Ordering::Relaxed), 0);
        permit.send(()).unwrap();
        timeout(WAIT, closure).await.unwrap().unwrap();
        assert_eq!(read.load(Ordering::Relaxed), MAX_PULL_BYTES);
    }
}

#[tokio::test]
async fn pull_fetch_rejects_mismatched_length_before_offering_demand() {
    let mut fetch = fetch(&b"ok"[..], 2, 3);
    assert!(matches!(
        receive(&mut fetch.events).await,
        FetchResponseMsg::ProcessResponse(_, Err(NetworkError::LoadCancelled))
    ));
    assert_eq!(finish(fetch).await, Err(NetworkError::LoadCancelled));
}

#[tokio::test]
async fn pull_fetch_dropped_callback_retires_an_idle_source() {
    let read = Arc::new(AtomicUsize::new(0));
    let (closed, closure) = oneshot::channel();
    let mut fetch = fetch(
        Source {
            bytes: Cursor::new(b"ok".to_vec()),
            read: read.clone(),
            gate: None,
            closed: Some(closed),
        },
        2,
        2,
    );
    drop(demand(&mut fetch).await);
    assert_eq!(finish(fetch).await, Err(NetworkError::LoadCancelled));
    timeout(WAIT, closure).await.unwrap().unwrap();
    assert_eq!(read.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn pull_fetch_short_source_delivers_an_error_without_a_partial_chunk() {
    let mut fetch = fetch(&b"x"[..], 2, 2);
    let credit = demand(&mut fetch).await;
    credit.send(PullBodyCommand::Pull).unwrap();
    assert!(matches!(
        finish(fetch).await,
        Err(NetworkError::ResourceLoadError(_))
    ));
}
