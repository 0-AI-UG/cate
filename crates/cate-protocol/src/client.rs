use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Extensible hello metadata. Keep the outer hello envelope stable so older
/// native peers can still negotiate version recovery. Version-only readers
/// already ignore extra fields within this metadata object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloInfo {
    #[serde(flatten)]
    pub version: crate::VersionInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientDeclaration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulk: Option<Box<crate::BulkHandle>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<crate::CallerToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel: Option<crate::tunnel_rpc::TunnelTicket>,
    /// The workspace a connection to the machine's socket is for; none means
    /// the machine itself. A caller's token names its workspace instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The acceptor's reason for not serving that workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Box<crate::workspaces_rpc::WorkspaceRefusal>>,
}
impl From<crate::VersionInfo> for HelloInfo {
    fn from(version: crate::VersionInfo) -> Self {
        Self {
            version,
            client: None,
            bulk: None,
            caller: None,
            tunnel: None,
            workspace: None,
            refused: None,
        }
    }
}

impl HelloInfo {
    /// Name the workspace of the machine this connection is for; none leaves
    /// it to the machine or to a folder's own runtime.
    pub fn naming(mut self, workspace: Option<String>) -> Self {
        self.workspace = workspace;
        self
    }
}

/// Declared abilities, independent of platform and transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClientFeature {
    Webview,
    PageDriver,
    Passkeys,
    Windows,
    Canvas,
    FileDrop,
    OsFiles,
    OsNotifications,
    ScreenCapture,
    Clipboard,
    Camera,
}

/// What the person holds, so others can draw it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    #[default]
    Computer,
    Phone,
}

/// Untrusted declaration until transport/runtime admission succeeds. Public-key
/// bytes are opaque here; this does not verify a key format or possession.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientDeclaration {
    pub public_key: Vec<u8>,
    pub name: String,
    pub features: Vec<String>,
    #[serde(default)]
    pub kind: DeviceKind,
}
impl ClientDeclaration {
    pub fn valid(&self) -> bool {
        !self.public_key.is_empty()
            && self.public_key.len() <= 4096
            && !self.name.is_empty()
            && self.name.len() <= 128
            && !self.name.chars().any(char::is_control)
            && self.features.len() <= 64
            && self.features.iter().all(|feature| feature.len() <= 64)
    }
    /// Ignore bounded unknown entries for forward-compatible feature discovery.
    pub fn supported_features(&self) -> BTreeSet<ClientFeature> {
        self.features
            .iter()
            .filter_map(|name| {
                Some(match name.as_str() {
                    "webview" => ClientFeature::Webview,
                    "pageDriver" => ClientFeature::PageDriver,
                    "passkeys" => ClientFeature::Passkeys,
                    "windows" => ClientFeature::Windows,
                    "canvas" => ClientFeature::Canvas,
                    "fileDrop" => ClientFeature::FileDrop,
                    "osFiles" => ClientFeature::OsFiles,
                    "osNotifications" => ClientFeature::OsNotifications,
                    "screenCapture" => ClientFeature::ScreenCapture,
                    "clipboard" => ClientFeature::Clipboard,
                    "camera" => ClientFeature::Camera,
                    _ => return None,
                })
            })
            .collect()
    }
}
