//! What this phone keeps: its key in the Keychain, and its settings in the
//! app's files.

use super::bridge::Bridge;
use cate_foundation::{SecretKeyDer, SigningKey, device_id};
use cate_transport::DirectIdentity;
use serde::{Deserialize, Serialize};
use serde_json::json;

const DEVICE_KEY: &str = "device-key";
const SETTINGS: &str = "settings";

pub(super) struct Identity {
    /// This client's id, as the desktop derives one from its key.
    pub(super) client_id: String,
    /// The same key, as connections present it.
    pub(super) tls: DirectIdentity,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredKey {
    format: u32,
    pkcs8: SecretKeyDer,
    public_key: Vec<u8>,
}

/// The device key, made on the first launch. A stored one that does not hold
/// is replaced: the computers paired with it must pair again.
pub(super) async fn identity(bridge: &Bridge) -> Result<Identity, String> {
    let stored: Option<String> = bridge
        .ask("keychain.get", json!({ "name": DEVICE_KEY }))
        .await?;
    let usable = stored.and_then(|json| {
        let stored: StoredKey = serde_json::from_str(&json).ok()?;
        let key = SigningKey::from_pkcs8(stored.pkcs8.as_bytes()).ok()?;
        (stored.format == 1 && key.public_key().as_slice() == stored.public_key)
            .then_some(stored.pkcs8)
    });
    let pkcs8 = match usable {
        Some(pkcs8) => pkcs8,
        None => {
            let (key, pkcs8) = SigningKey::generate().map_err(|error| error.to_string())?;
            let stored = StoredKey {
                format: 1,
                public_key: key.public_key().to_vec(),
                pkcs8,
            };
            let value = serde_json::to_string(&stored).map_err(|error| error.to_string())?;
            bridge
                .ask::<()>(
                    "keychain.set",
                    json!({ "name": DEVICE_KEY, "value": value }),
                )
                .await?;
            stored.pkcs8
        }
    };
    let tls = DirectIdentity::from_pkcs8(pkcs8.as_bytes()).map_err(|error| error.to_string())?;
    Ok(Identity {
        client_id: device_id(tls.public_key()),
        tls,
    })
}

/// Where a tapped web link opens on this phone.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum LinkOpenTarget {
    #[default]
    Ask,
    Cate,
    External,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Settings {
    pub(super) link_open_target: LinkOpenTarget,
    #[serde(flatten)]
    pub(super) theme: super::theme::Choice,
}

/// Settings that cannot be read are the defaults.
pub(super) async fn settings(bridge: &Bridge) -> Result<Settings, String> {
    let stored: Option<String> = bridge
        .ask("device.get", json!({ "name": SETTINGS }))
        .await?;
    Ok(stored
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default())
}

pub(super) async fn save_settings(bridge: &Bridge, settings: &Settings) -> Result<(), String> {
    let value = serde_json::to_string(settings).map_err(|error| error.to_string())?;
    bridge
        .ask("device.set", json!({ "name": SETTINGS, "json": value }))
        .await
}
