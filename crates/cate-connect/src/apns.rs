//! Push delivery through Apple's push service: HTTP/2 with an ES256 token
//! signed by the team's .p8 key. The alert is generic; the device's
//! notification extension replaces it with the sealed content.

use crate::limits::lock;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use cate_foundation::sha256_hex;
use cate_protocol::{
    push::{ConnectPush, ConnectPushResult},
    rendezvous::RuntimeKey,
};
use reqwest::{Client, StatusCode, header};
use serde::Deserialize;
use serde_json::json;
use std::{
    fmt, io,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const PRODUCTION: &str = "https://api.push.apple.com";
const SANDBOX: &str = "https://api.sandbox.push.apple.com";
const REQUEST: Duration = Duration::from_secs(10);
/// Apple refuses a token older than an hour.
const TOKEN_LIFETIME: Duration = Duration::from_secs(50 * 60);
const PUSH_TTL_SECONDS: u64 = 60 * 60;
const MAX_REASON_BYTES: usize = 1024;

#[derive(Clone)]
pub struct ApnsConfig {
    /// The .p8 key in PEM form.
    pub key: String,
    pub key_id: String,
    pub team_id: String,
    /// The app's bundle id.
    pub topic: String,
    /// Tests send both environments to a local server instead of Apple.
    pub origin: Option<String>,
}

impl fmt::Debug for ApnsConfig {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("ApnsConfig([REDACTED])")
    }
}

struct Token {
    value: String,
    issued: SystemTime,
}

pub(crate) struct Apns {
    client: Client,
    key: EcdsaKeyPair,
    config: ApnsConfig,
    token: Mutex<Option<Token>>,
}

impl Apns {
    pub(crate) fn new(config: ApnsConfig) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid APNs key");
        let body: String = config
            .key
            .trim()
            .strip_prefix("-----BEGIN PRIVATE KEY-----")
            .and_then(|text| text.strip_suffix("-----END PRIVATE KEY-----"))
            .ok_or_else(invalid)?
            .split_whitespace()
            .collect();
        let der = STANDARD.decode(body).map_err(|_| invalid())?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der)
            .map_err(|_| invalid())?;
        let client = Client::builder()
            .http2_prior_knowledge()
            .https_only(config.origin.is_none())
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST)
            .user_agent("cate-connect")
            .build()
            .map_err(|_| io::Error::other("APNs client unavailable"))?;
        Ok(Self {
            client,
            key,
            config,
            token: Mutex::default(),
        })
    }

    /// Deliver one push. `Err` names a failure for the log, without the
    /// target or Apple's URL.
    pub(crate) async fn send(
        &self,
        runtime: &RuntimeKey,
        push: &ConnectPush,
    ) -> Result<ConnectPushResult, String> {
        let Some((sandbox, token)) = target(&push.target) else {
            return Ok(ConnectPushResult::BadTarget);
        };
        let origin =
            self.config
                .origin
                .as_deref()
                .unwrap_or(if sandbox { SANDBOX } else { PRODUCTION });
        let now = SystemTime::now();
        let expiration = unix(now) + PUSH_TTL_SECONDS;
        // Groups a runtime's notifications without telling Apple its key.
        let thread = &sha256_hex(runtime)[..16];
        let body = json!({
            "aps": {
                "alert": { "title": "Cate", "body": "An agent needs your attention." },
                "sound": "default",
                "mutable-content": 1,
                "thread-id": thread,
            },
            "s": push.sealed,
        });
        let response = self
            .client
            .post(format!("{origin}/3/device/{token}"))
            .header(
                header::AUTHORIZATION,
                format!("bearer {}", self.token(now)?),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .header("apns-topic", &self.config.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", expiration)
            .header("apns-collapse-id", &push.collapse_id)
            .body(body.to_string())
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    "apns timeout".to_owned()
                } else {
                    "apns unreachable".to_owned()
                }
            })?;
        let status = response.status();
        if status == StatusCode::OK {
            return Ok(ConnectPushResult::Sent);
        }
        let reason = reason(response).await;
        if status == StatusCode::GONE
            || matches!(
                reason.as_str(),
                "BadDeviceToken" | "DeviceTokenNotForTopic" | "Unregistered"
            )
        {
            return Ok(ConnectPushResult::BadTarget);
        }
        if status == StatusCode::FORBIDDEN {
            // A refused provider token is renewed for the next push.
            lock(&self.token).take();
        }
        Err(format!("apns {} {reason}", status.as_u16()))
    }

    fn token(&self, now: SystemTime) -> Result<String, String> {
        let mut token = lock(&self.token);
        if let Some(token) = token.as_ref()
            && now
                .duration_since(token.issued)
                .is_ok_and(|age| age < TOKEN_LIFETIME)
        {
            return Ok(token.value.clone());
        }
        let encode = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let unsigned = format!(
            "{}.{}",
            encode(json!({ "alg": "ES256", "kid": self.config.key_id })),
            encode(json!({ "iss": self.config.team_id, "iat": unix(now) })),
        );
        let signature = self
            .key
            .sign(&SystemRandom::new(), unsigned.as_bytes())
            .map_err(|_| "apns token signing failed".to_owned())?;
        let value = format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()));
        *token = Some(Token {
            value: value.clone(),
            issued: now,
        });
        Ok(value)
    }
}

fn unix(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// `apns:<sandbox|production>:<hex device token>` as sandbox flag and token.
fn target(target: &str) -> Option<(bool, &str)> {
    let (environment, token) = target.strip_prefix("apns:")?.split_once(':')?;
    let sandbox = match environment {
        "sandbox" => true,
        "production" => false,
        _ => return None,
    };
    ((64..=200).contains(&token.len())
        && token
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
    .then_some((sandbox, token))
}

/// Apple's reason word, or nothing for any other text.
async fn reason(mut response: reqwest::Response) -> String {
    #[derive(Deserialize)]
    struct Refusal {
        reason: String,
    }
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if body.len() + chunk.len() > MAX_REASON_BYTES {
            return String::new();
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<Refusal>(&body)
        .map(|refusal| refusal.reason)
        .ok()
        .filter(|reason| reason.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_apple_targets_with_a_hex_token_are_delivered() {
        let token = "ab".repeat(32);
        assert_eq!(
            target(&format!("apns:sandbox:{token}")),
            Some((true, token.as_str()))
        );
        assert_eq!(
            target(&format!("apns:production:{token}")),
            Some((false, token.as_str()))
        );
        for bad in [
            "apns:sandbox:ab".to_owned(),
            format!("apns:other:{token}"),
            format!("fcm:sandbox:{token}"),
            format!("apns:sandbox:{}", token.to_uppercase()),
            format!("apns:sandbox:{}/..", token),
        ] {
            assert_eq!(target(&bad), None, "{bad}");
        }
    }
}
