use std::io::{self, Cursor, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use crossbeam_channel::Receiver as EmbedderReceiver;
use embedder_traits::WebResourceResponse;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use net::embedder::{NetToEmbedderMsg, WebResourceReply};
use net::pull_body::{MAX_PULL_BYTES, PullBody};
use net::request_interceptor::RequestInterceptor;
use net_traits::blob_url_store::UrlWithBlobClaim;
use net_traits::request::{Referrer, RequestBuilder};
use net_traits::{NetworkError, ResourceFetchTiming, ResourceTimingType};
use servo_url::ServoUrl;
use tokio::sync::oneshot;
use tokio::time::timeout;

const DEADLINE: Duration = Duration::from_secs(5);

#[test]
fn pull_interceptor_ordinary_fetch_refuses_an_unconsumed_body() {
    // Initialize the upstream test harness's shared Fetch runtime.
    let _ = net::test_util::create_generic_embedder_proxy::<NetToEmbedderMsg>();
    let (proxy, requests) = super::create_generic_embedder_proxy_and_receiver();
    let read_bytes = Arc::new(AtomicUsize::new(0));
    let count = read_bytes.clone();
    let url = ServoUrl::parse("https://pull-body.invalid/ordinary").unwrap();
    let request = RequestBuilder::new(
        None,
        UrlWithBlobClaim::new(url.clone(), None),
        Referrer::NoReferrer,
    )
    .origin(url.origin())
    .policy_container(Default::default())
    .build();
    let provider = std::thread::spawn(move || {
        let NetToEmbedderMsg::WebResourceRequested(_, request, reply) =
            requests.recv_timeout(DEADLINE).unwrap()
        else {
            panic!("expected an intercepted resource request");
        };
        assert!(
            reply
                .send(WebResourceReply::Pull {
                    headers: WebResourceResponse::new(request.url.into_url()),
                    body: PullBody::new(
                        Source {
                            bytes: Cursor::new(b"x"),
                            read_bytes: count,
                            gate: None,
                            closed: None,
                        },
                        1,
                    ),
                })
                .is_ok()
        );
    });
    let response =
        super::fetch_with_context(request, &mut super::new_fetch_context(None, Some(proxy)));
    provider.join().unwrap();
    assert_eq!(
        response.get_network_error(),
        Some(&NetworkError::LoadCancelled)
    );
    assert_eq!(read_bytes.load(Ordering::Relaxed), 0);
}

struct Source {
    bytes: Cursor<&'static [u8]>,
    read_bytes: Arc<AtomicUsize>,
    gate: Option<(oneshot::Sender<()>, Receiver<()>)>,
    closed: Option<oneshot::Sender<()>>,
}

impl Read for Source {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if let Some((started, ready)) = self.gate.take() {
            started.send(()).unwrap();
            ready.recv_timeout(DEADLINE).map_err(io::Error::other)?;
        }
        let count = self.bytes.read(output)?;
        self.read_bytes.fetch_add(count, Ordering::Relaxed);
        Ok(count)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(closed) = self.closed.take() {
            let _ = closed.send(());
        }
    }
}

async fn open(
    interceptor: &RequestInterceptor,
    receiver: &EmbedderReceiver<NetToEmbedderMsg>,
    path: &str,
    source: impl Read + Send + 'static,
    length: u64,
) -> PullBody {
    let url = ServoUrl::parse(&format!("https://pull-body.invalid/{path}")).unwrap();
    let request = RequestBuilder::new(
        None,
        UrlWithBlobClaim::new(url.clone(), None),
        Referrer::NoReferrer,
    )
    .origin(url.origin())
    .policy_container(Default::default())
    .build();
    let receiver = receiver.clone();
    let provider = tokio::task::spawn_blocking(move || {
        let NetToEmbedderMsg::WebResourceRequested(_, request, reply) =
            receiver.recv_timeout(DEADLINE).unwrap()
        else {
            panic!("expected an intercepted resource request");
        };
        assert_eq!(request.url.as_url(), url.as_url());
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        assert!(
            reply
                .send(WebResourceReply::Pull {
                    headers: WebResourceResponse::new(request.url.into_url())
                        .headers(headers)
                        .status_code(StatusCode::PARTIAL_CONTENT),
                    body: PullBody::new(source, length),
                })
                .is_ok()
        );
    });
    let mut response = None;
    let timing = ResourceFetchTiming::new(ResourceTimingType::Resource).into();
    let body = timeout(
        DEADLINE,
        interceptor.intercept_response(&request, &mut response, &timing),
    )
    .await
    .unwrap()
    .unwrap();
    provider.await.unwrap();
    let response = response.unwrap();
    assert_eq!(
        response.status.try_code(),
        Some(StatusCode::PARTIAL_CONTENT)
    );
    assert_eq!(
        response.headers[header::CONTENT_LENGTH],
        HeaderValue::from(length)
    );
    body
}

#[tokio::test]
async fn pull_interceptor_delivers_headers_then_reads_only_granted_bytes() {
    let (proxy, requests) = super::create_generic_embedder_proxy_and_receiver();
    let interceptor = RequestInterceptor::new(proxy);
    let read_bytes = Arc::new(AtomicUsize::new(0));
    let mut body = open(
        &interceptor,
        &requests,
        "first",
        Source {
            bytes: Cursor::new(b"abcdefgh"),
            read_bytes: read_bytes.clone(),
            gate: None,
            closed: None,
        },
        8,
    )
    .await;
    assert_eq!(read_bytes.load(Ordering::Relaxed), 0);
    for credit in [0, MAX_PULL_BYTES + 1] {
        assert_eq!(
            body.pull(credit).await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    assert_eq!(read_bytes.load(Ordering::Relaxed), 0);
    assert_eq!(body.pull(3).await.unwrap().unwrap(), b"abc");

    let mut unrelated = open(&interceptor, &requests, "second", &b"ok"[..], 2).await;
    assert_eq!(unrelated.pull(2).await.unwrap().unwrap(), b"ok");
    assert_eq!(read_bytes.load(Ordering::Relaxed), 3);

    assert_eq!(body.pull(MAX_PULL_BYTES).await.unwrap().unwrap(), b"defgh");
    assert!(body.pull(1).await.unwrap().is_none());
    assert_eq!(read_bytes.load(Ordering::Relaxed), 8);
}

#[tokio::test]
async fn pull_interceptor_cancellation_resumes_one_read_and_short_body_is_terminal() {
    let (proxy, requests) = super::create_generic_embedder_proxy_and_receiver();
    let interceptor = RequestInterceptor::new(proxy);
    let read_bytes = Arc::new(AtomicUsize::new(0));
    let (started, waiting) = oneshot::channel();
    let (permit, gate) = mpsc::channel();
    let mut body = open(
        &interceptor,
        &requests,
        "cancelled",
        Source {
            bytes: Cursor::new(b"abcdef"),
            read_bytes: read_bytes.clone(),
            gate: Some((started, gate)),
            closed: None,
        },
        8,
    )
    .await;
    {
        let future = body.pull(4);
        tokio::pin!(future);
        tokio::select! {
            result = &mut future => panic!("read completed before credit was released: {result:?}"),
            result = timeout(DEADLINE, waiting) => result.unwrap().unwrap(),
        }
    }
    assert_eq!(read_bytes.load(Ordering::Relaxed), 0);
    permit.send(()).unwrap();
    assert_eq!(body.pull(2).await.unwrap().unwrap(), b"ab");
    assert_eq!(read_bytes.load(Ordering::Relaxed), 4);
    assert_eq!(body.pull(2).await.unwrap().unwrap(), b"cd");
    assert_eq!(read_bytes.load(Ordering::Relaxed), 4);
    assert_eq!(
        body.pull(4).await.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(
        body.pull(1).await.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert_eq!(read_bytes.load(Ordering::Relaxed), 6);
}

#[tokio::test]
async fn pull_interceptor_drop_releases_the_source_after_its_outstanding_read() {
    let (proxy, requests) = super::create_generic_embedder_proxy_and_receiver();
    let interceptor = RequestInterceptor::new(proxy);
    let read_bytes = Arc::new(AtomicUsize::new(0));
    let (started, waiting) = oneshot::channel();
    let (permit, gate) = mpsc::channel();
    let (closed, closure) = oneshot::channel();
    let mut body = open(
        &interceptor,
        &requests,
        "drop",
        Source {
            bytes: Cursor::new(b"abcdefgh"),
            read_bytes: read_bytes.clone(),
            gate: Some((started, gate)),
            closed: Some(closed),
        },
        8,
    )
    .await;
    {
        let future = body.pull(3);
        tokio::pin!(future);
        tokio::select! {
            result = &mut future => panic!("read completed before source was released: {result:?}"),
            result = timeout(DEADLINE, waiting) => result.unwrap().unwrap(),
        }
    }
    drop(body);
    permit.send(()).unwrap();
    timeout(DEADLINE, closure).await.unwrap().unwrap();
    assert_eq!(read_bytes.load(Ordering::Relaxed), 3);
}
