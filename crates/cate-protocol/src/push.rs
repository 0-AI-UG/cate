//! Device-sealed push payloads. The runtime seals each notification event for
//! one registered device; Cate Connect and the platform push service carry
//! only the sealed text and an opaque delivery target. The device's
//! notification extension opens the payload with its own key.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

/// A device push key: ChaCha20-Poly1305, 256 bits.
pub const PUSH_KEY_BYTES: usize = 32;
/// Nonce prefix of a sealed payload.
pub const PUSH_NONCE_BYTES: usize = 12;
/// Authentication tag suffix of a sealed payload.
pub const PUSH_TAG_BYTES: usize = 16;
/// Longest delivery target, `<service>:<address>`.
pub const MAX_PUSH_TARGET_BYTES: usize = 256;
/// Longest title and body a push carries, in characters.
pub const MAX_PUSH_TITLE_CHARS: usize = 200;
pub const MAX_PUSH_BODY_CHARS: usize = 1_000;
/// Longest collapse identifier the platform push service accepts.
pub const MAX_PUSH_COLLAPSE_BYTES: usize = 64;

/// One notification event as the device opens it. The device decides how to
/// show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushMessage {
    /// The network identity paired devices know the sender by.
    pub machine_id: String,
    pub workspace: PushWorkspace,
    /// The event kind, such as `agent.needsInput` or `runtime.warning`.
    pub kind: String,
    pub panel_id: Option<String>,
    pub title: String,
    pub body: String,
    /// On a question a typed reply answers: its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_id: Option<String>,
}

/// The workspace a notification came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushWorkspace {
    pub id: String,
    pub name: String,
}

impl PushMessage {
    /// Builds a message, bounding title and body to what a push carries.
    pub fn bounded(
        machine_id: String,
        workspace: PushWorkspace,
        kind: String,
        panel_id: Option<String>,
        title: &str,
        body: &str,
    ) -> Self {
        Self {
            machine_id,
            workspace,
            kind,
            panel_id,
            title: title.chars().take(MAX_PUSH_TITLE_CHARS).collect(),
            body: body.chars().take(MAX_PUSH_BODY_CHARS).collect(),
            ask_id: None,
        }
    }
}

/// Why pushes cannot reach the calling device right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PushBlocked {
    /// Network access is not through Cate Connect.
    CateConnectOff,
    /// Cate Connect is not reachable or does not send pushes.
    ServiceUnavailable,
}

/// The calling device's push registration as the runtime sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushStatus {
    pub registered: bool,
    pub blocked: Option<PushBlocked>,
    /// The last push to this device did not get through.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failing: bool,
}

/// The calling device asks to receive pushes: where its platform push
/// service delivers (`target`) and the base64 key pushes are sealed with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PushRegistration {
    pub target: String,
    pub key: String,
}

/// One sealed push the runtime hands to Cate Connect. Cate Connect reads only
/// the target and collapse identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectPush {
    pub target: String,
    pub sealed: String,
    pub collapse_id: String,
}

/// What Cate Connect answered for one push. `BadTarget`: the platform no
/// longer delivers to the target, so the runtime stops sending to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConnectPushResult {
    Sent,
    Unavailable,
    BadTarget,
    RateLimited,
    Failed,
}

/// Runtime to Cate Connect: deliver this push. `id` pairs the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConnectPushRequest {
    Push { id: String, push: ConnectPush },
}

/// Cate Connect to runtime: the answer for the push with this `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConnectPushReply {
    Pushed {
        id: String,
        result: ConnectPushResult,
    },
}

/// Longest push request identifier Cate Connect accepts.
pub const MAX_CONNECT_PUSH_ID_BYTES: usize = 64;
/// Longest sealed text Cate Connect accepts.
pub const MAX_CONNECT_SEALED_BYTES: usize = 3_000;

impl ConnectPush {
    /// The bounds Cate Connect checks before delivering.
    pub fn valid(&self) -> bool {
        valid_push_target(&self.target)
            && !self.sealed.is_empty()
            && self.sealed.len() <= MAX_CONNECT_SEALED_BYTES
            && decode_sealed_push(&self.sealed).is_some()
            && (1..=MAX_PUSH_COLLAPSE_BYTES).contains(&self.collapse_id.len())
            && self
                .collapse_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    }
}

/// A delivery target is `<service>:<address>`: lowercase alphanumeric
/// service, then letters, digits and `:._-`. Only Cate Connect reads it.
pub fn valid_push_target(target: &str) -> bool {
    let Some((service, address)) = target.split_once(':') else {
        return false;
    };
    target.len() <= MAX_PUSH_TARGET_BYTES
        && !service.is_empty()
        && service
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && !address.is_empty()
        && address
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":._-".contains(&byte))
}

/// Decodes a base64 device push key. Refuses any other length.
pub fn decode_push_key(key: &str) -> Option<[u8; PUSH_KEY_BYTES]> {
    STANDARD.decode(key).ok()?.try_into().ok()
}

pub fn encode_push_key(key: &[u8; PUSH_KEY_BYTES]) -> String {
    STANDARD.encode(key)
}

/// Base64 of nonce, ciphertext and tag: the layout CryptoKit's
/// `ChaChaPoly.SealedBox(combined:)` opens.
pub fn encode_sealed_push(combined: &[u8]) -> String {
    STANDARD.encode(combined)
}

/// Decodes sealed text, refusing anything shorter than a nonce and tag.
pub fn decode_sealed_push(sealed: &str) -> Option<Vec<u8>> {
    STANDARD
        .decode(sealed)
        .ok()
        .filter(|bytes| bytes.len() >= PUSH_NONCE_BYTES + PUSH_TAG_BYTES)
}

/// The identifier a device files the notification under. A newer event of the
/// same subject replaces the older; a notice without one stays distinct by its
/// sequence.
pub fn push_collapse_id(runtime_id: &str, subject: Option<&str>, notice: u64) -> String {
    let id = match subject {
        Some(subject) => format!("{runtime_id}.{subject}"),
        None => format!("{runtime_id}.notice.{notice}"),
    };
    let mut end = id.len().min(MAX_PUSH_COLLAPSE_BYTES);
    while !id.is_char_boundary(end) {
        end -= 1;
    }
    id[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_keys_and_collapse_ids_are_bounded() {
        let token = "ab".repeat(32);
        assert!(valid_push_target(&format!("apns:sandbox:{token}")));
        for target in [
            "no target",
            "apns",
            ":abc",
            "APNS:abc",
            "apns:",
            "apns:a/b",
            &format!("apns:{}", "a".repeat(MAX_PUSH_TARGET_BYTES)),
        ] {
            assert!(!valid_push_target(target), "{target}");
        }
        let key = [7; PUSH_KEY_BYTES];
        assert_eq!(decode_push_key(&encode_push_key(&key)), Some(key));
        assert_eq!(decode_push_key(&STANDARD.encode([0; 8])), None);
        assert_eq!(decode_push_key("not base64!"), None);

        assert_eq!(
            push_collapse_id("aaaaaaaaaaaaaaaa", Some("claude"), 5),
            "aaaaaaaaaaaaaaaa.claude"
        );
        assert_eq!(
            push_collapse_id("aaaaaaaaaaaaaaaa", None, 5),
            "aaaaaaaaaaaaaaaa.notice.5"
        );
        let long = push_collapse_id("r", Some(&"é".repeat(64)), 0);
        assert!(long.len() <= MAX_PUSH_COLLAPSE_BYTES);
        assert!(long.starts_with("r.é"));

        let message = PushMessage::bounded(
            "r".into(),
            PushWorkspace {
                id: "w".into(),
                name: "cate".into(),
            },
            "k".into(),
            None,
            &"t".repeat(300),
            &"b".repeat(2_000),
        );
        assert_eq!(message.title.len(), MAX_PUSH_TITLE_CHARS);
        assert_eq!(message.body.len(), MAX_PUSH_BODY_CHARS);
        assert_eq!(
            serde_json::to_value(&message).unwrap()["panelId"],
            serde_json::Value::Null
        );
        assert_eq!(decode_sealed_push(&STANDARD.encode([0; 27])), None);
    }

    #[test]
    fn connect_push_messages_match_the_cate_connect_schema() {
        let push = ConnectPush {
            target: format!("apns:sandbox:{}", "ab".repeat(32)),
            sealed: STANDARD.encode([1; 40]),
            collapse_id: "aaaaaaaaaaaaaaaa.claude".into(),
        };
        assert!(push.valid());
        let request = ConnectPushRequest::Push {
            id: "1".into(),
            push: push.clone(),
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            serde_json::json!({
                "t": "push",
                "id": "1",
                "push": {
                    "target": push.target,
                    "sealed": push.sealed,
                    "collapseId": "aaaaaaaaaaaaaaaa.claude",
                },
            })
        );
        for (wire, result) in [
            ("sent", ConnectPushResult::Sent),
            ("unavailable", ConnectPushResult::Unavailable),
            ("bad-target", ConnectPushResult::BadTarget),
            ("rate-limited", ConnectPushResult::RateLimited),
            ("failed", ConnectPushResult::Failed),
        ] {
            assert_eq!(
                serde_json::from_value::<ConnectPushReply>(
                    serde_json::json!({"t": "pushed", "id": "1", "result": wire})
                )
                .unwrap(),
                ConnectPushReply::Pushed {
                    id: "1".into(),
                    result
                }
            );
        }
        assert!(
            serde_json::from_value::<ConnectPushReply>(
                serde_json::json!({"t": "pushed", "id": "1", "result": "lost"})
            )
            .is_err()
        );
        for invalid in [
            ConnectPush {
                collapse_id: "with space".into(),
                ..push.clone()
            },
            ConnectPush {
                sealed: "not base64!".into(),
                ..push.clone()
            },
            ConnectPush {
                target: "APNS:x".into(),
                ..push
            },
        ] {
            assert!(!invalid.valid());
        }
    }
}
