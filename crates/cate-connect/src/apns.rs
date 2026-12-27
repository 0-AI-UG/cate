//! Sends pushes to Apple's push service over HTTP/2 with token authentication:
//! an ES256 token signed with the team's key, renewed before Apple's hour. The
//! service reads only the target and adds a generic alert that the phone's
//! notification extension replaces with what it unseals.

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use cate_protocol::push::{ConnectPush, ConnectPushResult};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, StatusCode, client::conn::http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt as _;
use std::{
    fmt, io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

/// One push, connecting included.
const SEND: Duration = Duration::from_secs(8);
/// Apple refuses a token older than an hour.
const TOKEN_LIFETIME: Duration = Duration::from_secs(50 * 60);
/// How long a push is worth delivering.
const TTL: Duration = Duration::from_secs(60 * 60);
const MAX_REPLY_BYTES: usize = 4 * 1024;
const BAD_TOKEN: [&str; 3] = ["BadDeviceToken", "DeviceTokenNotForTopic", "Unregistered"];

#[derive(Clone)]
pub struct ApnsConfig {
    /// The `.p8` key, PEM.
    pub key: String,
    pub key_id: String,
    pub team_id: String,
    /// The phone app's bundle id.
    pub topic: String,
    /// A stand-in for Apple on this machine, spoken to without TLS. Tests
    /// only; no configuration variable sets it.
    pub stand_in: Option<SocketAddr>,
}

impl fmt::Debug for ApnsConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ApnsConfig(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Environment {
    Sandbox,
    Production,
}

/// `apns:<sandbox|production>:<hex token>`; nothing this service delivers to
/// otherwise.
fn target(target: &str) -> Option<(Environment, &str)> {
    let (environment, token) = target.strip_prefix("apns:")?.split_once(':')?;
    let environment = match environment {
        "sandbox" => Environment::Sandbox,
        "production" => Environment::Production,
        _ => return None,
    };
    ((64..=200).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some((environment, token))
}

type Connection = tokio::sync::Mutex<Option<http2::SendRequest<Full<Bytes>>>>;

pub(crate) struct Apns {
    key: EcdsaKeyPair,
    key_id: String,
    team_id: String,
    topic: String,
    stand_in: Option<SocketAddr>,
    tls: TlsConnector,
    token: Mutex<Option<(String, SystemTime)>>,
    sandbox: Connection,
    production: Connection,
}

impl Apns {
    /// Fails on a key that cannot sign; the message holds none of it.
    pub(crate) fn new(config: ApnsConfig) -> io::Result<Self> {
        let unusable = || io::Error::new(io::ErrorKind::InvalidInput, "unusable APNs key");
        let body: String = config
            .key
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with("-----"))
            .collect();
        let der = STANDARD.decode(body).map_err(|_| unusable())?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der)
            .map_err(|_| unusable())?;
        if config.stand_in.is_some_and(|one| !one.ip().is_loopback()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the APNs stand-in must be on this machine",
            ));
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_platform_verifier()
            .map_err(io::Error::other)?
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"h2".to_vec()];
        Ok(Self {
            key,
            key_id: config.key_id,
            team_id: config.team_id,
            topic: config.topic,
            stand_in: config.stand_in,
            tls: TlsConnector::from(Arc::new(tls)),
            token: Mutex::default(),
            sandbox: Connection::default(),
            production: Connection::default(),
        })
    }

    pub(crate) async fn send(&self, push: &ConnectPush) -> ConnectPushResult {
        let Some((environment, token)) = target(&push.target) else {
            return ConnectPushResult::BadTarget;
        };
        tokio::time::timeout(SEND, self.deliver(environment, token, push))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(ConnectPushResult::Failed)
    }

    async fn deliver(
        &self,
        environment: Environment,
        device: &str,
        push: &ConnectPush,
    ) -> io::Result<ConnectPushResult> {
        let now = SystemTime::now();
        let expires = now.duration_since(UNIX_EPOCH).map_err(io::Error::other)? + TTL;
        let payload = serde_json::json!({
            "aps": {
                "alert": { "title": "Cate", "body": "An agent needs your attention." },
                "sound": "default",
                "mutable-content": 1,
            },
            "s": push.sealed,
        });
        let mut sender = self.connection(environment).await?;
        let request = Request::post(format!("{}/3/device/{device}", self.origin(environment)))
            .header(
                "authorization",
                format!("bearer {}", self.provider_token(now)?),
            )
            .header("apns-topic", &self.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", expires.as_secs())
            .header("apns-collapse-id", &push.collapse_id)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(payload.to_string())))
            .map_err(io::Error::other)?;
        sender.ready().await.map_err(io::Error::other)?;
        let response = sender
            .send_request(request)
            .await
            .map_err(io::Error::other)?;
        let status = response.status();
        if status == StatusCode::OK {
            return Ok(ConnectPushResult::Sent);
        }
        let body = Limited::new(response.into_body(), MAX_REPLY_BYTES)
            .collect()
            .await
            .map_err(|_| io::ErrorKind::InvalidData)?
            .to_bytes();
        let reason = serde_json::from_slice::<serde_json::Value>(&body).ok();
        let reason = reason.as_ref().and_then(|value| value["reason"].as_str());
        if status == StatusCode::GONE || reason.is_some_and(|reason| BAD_TOKEN.contains(&reason)) {
            return Ok(ConnectPushResult::BadTarget);
        }
        // A refused provider token is made anew for the next push.
        if status == StatusCode::FORBIDDEN {
            *self.token.lock().expect("APNs token") = None;
        }
        Ok(ConnectPushResult::Failed)
    }

    fn origin(&self, environment: Environment) -> String {
        match (self.stand_in, environment) {
            (Some(address), _) => format!("http://{address}"),
            (None, Environment::Sandbox) => "https://api.sandbox.push.apple.com".into(),
            (None, Environment::Production) => "https://api.push.apple.com".into(),
        }
    }

    /// The environment's one connection, made again when it dropped.
    async fn connection(
        &self,
        environment: Environment,
    ) -> io::Result<http2::SendRequest<Full<Bytes>>> {
        let mut held = match environment {
            Environment::Sandbox => &self.sandbox,
            Environment::Production => &self.production,
        }
        .lock()
        .await;
        if let Some(sender) = held.as_ref().filter(|sender| !sender.is_closed()) {
            return Ok(sender.clone());
        }
        let sender = match self.stand_in {
            Some(address) => handshake(TcpStream::connect(address).await?).await?,
            None => {
                let origin = self.origin(environment);
                let host = origin.trim_start_matches("https://").to_owned();
                let tcp = TcpStream::connect((host.as_str(), 443)).await?;
                let name = ServerName::try_from(host).map_err(io::Error::other)?;
                handshake(self.tls.connect(name, tcp).await?).await?
            }
        };
        *held = Some(sender.clone());
        Ok(sender)
    }

    fn provider_token(&self, now: SystemTime) -> io::Result<String> {
        let mut held = self.token.lock().expect("APNs token");
        if let Some((token, issued)) = held.as_ref()
            && now
                .duration_since(*issued)
                .is_ok_and(|age| age < TOKEN_LIFETIME)
        {
            return Ok(token.clone());
        }
        let issued = now.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
        let part = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let unsigned = format!(
            "{}.{}",
            part(serde_json::json!({ "alg": "ES256", "kid": self.key_id })),
            part(serde_json::json!({ "iss": self.team_id, "iat": issued.as_secs() })),
        );
        let signature = self
            .key
            .sign(&SystemRandom::new(), unsigned.as_bytes())
            .map_err(|_| io::Error::other("APNs token not signed"))?;
        let token = format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(signature));
        *held = Some((token.clone(), now));
        Ok(token)
    }
}

async fn handshake(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
) -> io::Result<http2::SendRequest<Full<Bytes>>> {
    let (sender, connection) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    // It ends when Apple closes it or the sender is dropped.
    tokio::spawn(connection);
    Ok(sender)
}
