//! Pushes to a stand-in for Apple's push service on this machine.

use crate::support::{Fixture, identity, registration, until};
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use cate_connect::ApnsConfig;
use cate_protocol::push::{ConnectPush, ConnectPushResult, PushMessage, PushWorkspace};
use cate_transport::push::{open_push, seal_push};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, server::conn::http2, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;

const KEY: [u8; 32] = [3; 32];

#[derive(Default)]
struct Received {
    /// Path, headers and body of each request, as text.
    requests: Vec<(String, String, String)>,
}

/// Knows the token of `ab`s and no other.
async fn apple() -> (SocketAddr, Arc<Mutex<Received>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let received = Arc::new(Mutex::new(Received::default()));
    let kept = received.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let kept = kept.clone();
            let answer = service_fn(move |request: Request<Incoming>| {
                let kept = kept.clone();
                async move {
                    let path = request.uri().path().to_owned();
                    let headers = format!("{:?}", request.headers());
                    let body = request.into_body().collect().await.unwrap().to_bytes();
                    let body = String::from_utf8(body.to_vec()).unwrap();
                    let known = path.ends_with(&"ab".repeat(32));
                    kept.lock().unwrap().requests.push((path, headers, body));
                    let mut response = Response::new(Full::new(Bytes::from_static(if known {
                        b""
                    } else {
                        br#"{"reason":"BadDeviceToken"}"#
                    })));
                    if !known {
                        *response.status_mut() = hyper::StatusCode::BAD_REQUEST;
                    }
                    Ok::<_, Infallible>(response)
                }
            });
            tokio::spawn(
                http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(tcp), answer),
            );
        }
    });
    (address, received)
}

/// A key of the test's own, as Apple's `.p8` files hold one.
fn p8() -> String {
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .unwrap();
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(key.as_ref())
    )
}

#[tokio::test]
async fn apple_gets_only_the_sealed_text_and_a_dead_token_is_told() {
    let (stand_in, received) = apple().await;
    let fixture = Fixture::start(|config| {
        config.apns = Some(ApnsConfig {
            key: p8(),
            key_id: "KEYID".into(),
            team_id: "TEAMID".into(),
            topic: "test.topic".into(),
            stand_in: Some(stand_in),
        });
    })
    .await;
    let runtime = identity();
    let host = fixture.client(&runtime);
    host.register(&registration(&[], None), until())
        .await
        .unwrap();
    let message = PushMessage::bounded(
        "0123456789abcdef".into(),
        PushWorkspace {
            id: "fedcba9876543210".into(),
            name: "secret-project".into(),
        },
        "agent.needsPermission".into(),
        Some("panel".into()),
        "Claude needs permission",
        "rm -rf /home/someone/private",
    );
    let sealed = seal_push(&KEY, &message).unwrap();
    let push = |token: &str| ConnectPush {
        target: format!("apns:sandbox:{}", token.repeat(32)),
        sealed: sealed.clone(),
        collapse_id: "0123456789abcdef.panel".into(),
    };
    assert_eq!(
        host.push(push("ab"), until()).await.unwrap(),
        ConnectPushResult::Sent
    );
    assert_eq!(
        host.push(push("cd"), until()).await.unwrap(),
        ConnectPushResult::BadTarget
    );

    let received = received.lock().unwrap();
    let (path, headers, body) = &received.requests[0];
    assert_eq!(path, &format!("/3/device/{}", "ab".repeat(32)));
    assert!(headers.contains("test.topic") && headers.contains("bearer "));
    for secret in ["secret-project", "private", "Claude", "needsPermission"] {
        assert!(!body.contains(secret) && !headers.contains(secret));
    }
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["aps"]["mutable-content"], 1);
    let opened = open_push(&KEY, body["s"].as_str().unwrap()).unwrap();
    assert_eq!(opened, message);
}
