//! Push delivery against a local HTTP/2 server with a key made here.

use crate::support::{Fixture, SCOPE, identity, registration, until};
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{
        ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
        UnparsedPublicKey,
    },
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use cate_connect::{ApnsConfig, Rate};
use cate_protocol::push::{ConnectPush, ConnectPushResult, PUSH_KEY_BYTES, PushMessage};
use cate_transport::push::{open_push, seal_push};
use http_body_util::{BodyExt, Full};
use hyper::{
    HeaderMap, Request, Response, StatusCode, Version, body::Incoming, server::conn::http2,
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::Value;
use std::{
    collections::VecDeque,
    convert::Infallible,
    io,
    sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, task::JoinHandle};

struct Delivery {
    path: String,
    headers: HeaderMap,
    body: Value,
}

type Replies = Arc<Mutex<VecDeque<(StatusCode, &'static str)>>>;

/// Answers from `replies`, then with 200.
struct FakeApns {
    config: ApnsConfig,
    public_key: Vec<u8>,
    deliveries: Arc<Mutex<Vec<Delivery>>>,
    replies: Replies,
    task: JoinHandle<()>,
}

impl Drop for FakeApns {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeApns {
    async fn start() -> Self {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .unwrap();
        let key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let deliveries = Arc::new(Mutex::new(Vec::new()));
        let replies = Replies::default();
        let task = tokio::spawn({
            let (deliveries, replies) = (deliveries.clone(), replies.clone());
            async move {
                loop {
                    let (tcp, _) = listener.accept().await.unwrap();
                    let (deliveries, replies) = (deliveries.clone(), replies.clone());
                    tokio::spawn(http2::Builder::new(TokioExecutor::new()).serve_connection(
                        TokioIo::new(tcp),
                        service_fn(move |request| {
                            receive(request, deliveries.clone(), replies.clone())
                        }),
                    ));
                }
            }
        });
        Self {
            config: ApnsConfig {
                key: format!(
                    "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                    STANDARD.encode(pkcs8.as_ref())
                ),
                key_id: "TESTKEY".into(),
                team_id: "TESTTEAM".into(),
                topic: "com.example.test".into(),
                origin: Some(origin),
            },
            public_key: key.public_key().as_ref().to_vec(),
            deliveries,
            replies,
            task,
        }
    }
}

async fn receive(
    request: Request<Incoming>,
    deliveries: Arc<Mutex<Vec<Delivery>>>,
    replies: Replies,
) -> Result<Response<Full<Bytes>>, Infallible> {
    assert_eq!(request.version(), Version::HTTP_2);
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    let body = request.into_body().collect().await.unwrap().to_bytes();
    deliveries.lock().unwrap().push(Delivery {
        path,
        headers,
        body: serde_json::from_slice(&body).unwrap(),
    });
    let (status, body) = replies
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or((StatusCode::OK, ""));
    Ok(Response::builder()
        .status(status)
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .unwrap())
}

const KEY: [u8; PUSH_KEY_BYTES] = [3; PUSH_KEY_BYTES];

fn message() -> PushMessage {
    PushMessage {
        runtime_id: "runtime".into(),
        workspace: "workspace".into(),
        kind: "agent.needsInput".into(),
        panel_id: None,
        title: "Secret title".into(),
        body: "Secret body".into(),
    }
}

fn push() -> ConnectPush {
    ConnectPush {
        target: format!("apns:sandbox:{}", "ab".repeat(32)),
        sealed: seal_push(&KEY, &message()).unwrap(),
        collapse_id: "runtime.panel".into(),
    }
}

#[tokio::test]
async fn a_registered_runtime_sends_sealed_pushes_through_apns() {
    let apple = FakeApns::start().await;
    let fixture = Fixture::start(|config| {
        config.apns = Some(apple.config.clone());
        config.limits.pushes_per_key = Rate::new(6.0, 0.001);
    })
    .await;
    let runtime = identity();
    let host = fixture.client(&runtime);
    let send = |push: ConnectPush| host.push(push, until());
    assert_eq!(
        send(push()).await.unwrap_err().kind(),
        io::ErrorKind::NotFound,
        "only a registered runtime sends"
    );
    assert!(
        host.register(&registration(&[], None), until())
            .await
            .unwrap()
            .push
    );
    assert_eq!(send(push()).await.unwrap(), ConnectPushResult::Sent);
    let first_token = {
        let deliveries = apple.deliveries.lock().unwrap();
        let [delivery] = deliveries.as_slice() else {
            panic!("one delivery");
        };
        assert_eq!(delivery.path, format!("/3/device/{}", "ab".repeat(32)));
        let header = |name: &str| delivery.headers[name].to_str().unwrap();
        assert_eq!(header("apns-topic"), "com.example.test");
        assert_eq!(header("apns-push-type"), "alert");
        assert_eq!(header("apns-priority"), "10");
        assert_eq!(header("apns-collapse-id"), "runtime.panel");
        assert!(header("apns-expiration").parse::<u64>().unwrap() > 0);
        assert_eq!(delivery.body["aps"]["mutable-content"], 1);
        assert!(!delivery.body.to_string().contains("Secret"));
        assert_eq!(
            open_push(&KEY, delivery.body["s"].as_str().unwrap()),
            Some(message())
        );
        let token = header("authorization").strip_prefix("bearer ").unwrap();
        let (signed, signature) = token.rsplit_once('.').unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &apple.public_key)
            .verify(
                signed.as_bytes(),
                &URL_SAFE_NO_PAD.decode(signature).unwrap(),
            )
            .unwrap();
        let claims: Vec<Value> = signed
            .split('.')
            .map(|part| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap())
            .collect();
        assert_eq!(claims[0]["kid"], "TESTKEY");
        assert_eq!(claims[1]["iss"], "TESTTEAM");
        token.to_owned()
    };

    apple.replies.lock().unwrap().extend([
        (StatusCode::GONE, r#"{"reason":"Unregistered"}"#),
        (StatusCode::BAD_REQUEST, r#"{"reason":"BadDeviceToken"}"#),
        (
            StatusCode::FORBIDDEN,
            r#"{"reason":"ExpiredProviderToken"}"#,
        ),
    ]);
    assert_eq!(send(push()).await.unwrap(), ConnectPushResult::BadTarget);
    assert_eq!(send(push()).await.unwrap(), ConnectPushResult::BadTarget);
    assert_eq!(send(push()).await.unwrap(), ConnectPushResult::Failed);
    assert_eq!(send(push()).await.unwrap(), ConnectPushResult::Sent);
    {
        let deliveries = apple.deliveries.lock().unwrap();
        let token = |index: usize| deliveries[index].headers["authorization"].to_str().unwrap();
        assert!(token(3).ends_with(&first_token), "one token is reused");
        assert!(!token(4).ends_with(&first_token), "a refused one is not");
    }
    let foreign = ConnectPush {
        target: "fcm:token".into(),
        ..push()
    };
    assert_eq!(send(foreign).await.unwrap(), ConnectPushResult::BadTarget);
    assert_eq!(send(push()).await.unwrap(), ConnectPushResult::RateLimited);
    let lines = fixture.lines.lock().unwrap();
    assert!(lines.contains(&"apns 403 ExpiredProviderToken".to_owned()));
    assert!(lines.iter().all(|line| !line.contains("abab")));
}

#[tokio::test]
async fn pushes_are_unavailable_without_a_key() {
    let fixture = Fixture::start(|_| {}).await;
    let runtime = identity();
    let host = fixture.client(&runtime);
    host.register(&registration(&[], None), until())
        .await
        .unwrap();
    assert_eq!(
        host.push(push(), until()).await.unwrap(),
        ConnectPushResult::Unavailable
    );
    host.withdraw(SCOPE, until()).await.unwrap();
    assert!(host.push(push(), until()).await.is_err());
}
