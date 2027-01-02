//! Wire declarations only. No dispatch, I/O or platform implementation.
use serde::{Deserialize, Serialize};
pub mod browser_data_rpc;
pub mod browser_history_rpc;
pub mod browser_host;
pub mod browser_password_rpc;
mod bulk;
mod caller;
mod client;
pub use caller::CallerToken;
mod engine_metadata;
pub use bulk::{
    BULK_CHUNK_BYTES, BULK_WINDOW_BYTES, BulkControl, BulkDescriptor, BulkHandle, BulkTicket,
};
pub use engine_metadata::{
    EngineMetadataError, MACHINE_ENGINE_MISSING_EXIT, MACHINE_RUNTIME_MISSING_EXIT,
    MachineInstallStatus, cli_metadata_matches, verify_engine_metadata,
};
pub mod agent_notices;
pub mod agent_rpc;
pub mod cli_rpc;
mod document;
pub mod document_rpc;
pub mod external_api;
pub mod file_rpc;
pub mod github_rpc;
pub mod machine_folders;
pub mod notification_rpc;
pub mod pairing;
pub mod presence_rpc;
pub mod push;
pub mod relay_admission;
pub mod rendezvous;
pub mod repository_rpc;
pub mod runtime_rpc;
pub mod screen_rpc;
pub mod skill_rpc;
pub mod terminal_rpc;
pub mod terminal_screen;
pub mod trust_rpc;
pub mod tunnel_rpc;
pub mod workspace_rpc;
pub mod workspaces_rpc;
pub use document_rpc::{
    CloseBlocker, ClosePreparation, ClosingAgent, ClosingWork, DocumentChanges,
    DocumentFeedFailure, DocumentFeedItem, DocumentPollReply, DocumentPollRequest,
    DocumentResumeRequest, DocumentResumeState, DocumentResumed, DocumentRpcResult,
    DocumentSubscribed, DocumentSubscriptionRequest, DocumentUploadRequest,
};
mod json;
pub use json::decode_json;
mod rpc;
pub use client::{ClientDeclaration, ClientFeature, DeviceKind, HelloInfo};
pub use document::{
    DocumentAck, DocumentCommandError, DocumentEvent, DocumentMutation, DocumentSnapshot,
    DocumentWarning, EditorRevealPosition, EditorRevealRequest, OperationKey, PersistenceProblem,
};
pub use rpc::{Message, MethodScope, MethodSpec, Reply, RpcError, RpcErrorCode, RpcMethod};

/// Compatibility for the native protocol. This is independent of product releases.
pub const COMPATIBILITY_VERSION: u32 = 552;
/// The native protocol is separate from the TypeScript application's wire format.
pub const PROTOCOL_NAME: &str = "cate-native";
/// Identity marker in the engine executable's path-free metadata response.
pub const ENGINE_ARTIFACT: &str = "cate-engine";
pub const CLI_ARTIFACT: &str = "cate-cli";
/// Maximum serialized control-envelope payload, excluding the frame header.
pub const MAX_CONTROL_BYTES: usize = 1024 * 1024;
/// Requests one connection may have open. Every shown screen keeps one, and
/// every Files view up to three.
pub const MAX_OPEN_REQUESTS: usize = 32 + screen_rpc::MAX_VIEWS + 3 * file_rpc::MAX_FILE_VIEWS;

/// Diagnostic artifact identity, independent of wire compatibility. An absent ID
/// is an unidentified development build, not an updatable release identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub id: Option<String>,
    pub target: String,
}
impl Default for BuildInfo {
    fn default() -> Self {
        Self {
            id: match env!("CATE_COMPILED_BUILD_ID") {
                "" => None,
                id => Some(id.to_owned()),
            },
            target: env!("CATE_COMPILED_TARGET").to_owned(),
        }
    }
}
impl BuildInfo {
    pub fn valid(&self) -> bool {
        fn identifier(value: &str, limit: usize) -> bool {
            !value.is_empty()
                && value.len() <= limit
                && value.as_bytes()[0].is_ascii_alphanumeric()
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
        }
        self.id.as_ref().is_none_or(|id| identifier(id, 80)) && identifier(&self.target, 128)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub product: String,
    pub compatibility: u32,
    pub protocol: String,
    /// Missing in older peers. It supplies no artifact-signature proof.
    #[serde(default)]
    pub build: Option<Box<BuildInfo>>,
}

impl Default for VersionInfo {
    fn default() -> Self {
        Self {
            product: cate_model::PRODUCT_VERSION.to_owned(),
            compatibility: COMPATIBILITY_VERSION,
            protocol: PROTOCOL_NAME.to_owned(),
            build: Some(Box::new(BuildInfo::default())),
        }
    }
}

/// Product release numbers do not determine wire compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compatibility {
    Compatible,
    RecoveryOnly,
}

impl VersionInfo {
    /// A foreign protocol cannot use even the native version/update recovery
    /// channel. Integer-version mismatch within Cate permits recovery only.
    pub fn compatibility_with(&self, peer: &Self) -> Option<Compatibility> {
        if self.protocol != PROTOCOL_NAME || peer.protocol != PROTOCOL_NAME {
            return None;
        }
        Some(if self.compatibility == peer.compatibility {
            Compatibility::Compatible
        } else {
            Compatibility::RecoveryOnly
        })
    }
}

/// Only implemented bootstrap commands belong in this catalog.
pub mod api {
    crate::rpc::methods! {
        include [];
        Version, VERSION, "version", () => crate::VersionInfo, Recovery, 1000;
    }
    pub const VERSION_METHOD: crate::MethodSpec = <Version as crate::RpcMethod>::SPEC;
}
