use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Control envelopes. Request identities are scoped to a connection and sender.
/// Dispatch, admission and cancellation execution belong to transport/runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Message {
    Hello {
        version: crate::HelloInfo,
    },
    Request {
        id: u64,
        method: String,
        params: Value,
    },
    Response {
        id: u64,
        reply: Reply,
    },
    Cancel {
        id: u64,
    },
    /// Terminal server message for an admitted workspace control session.
    RuntimeStopped(crate::runtime_rpc::RuntimeStopped),
    /// Only on an explicitly opened/admitted dedicated resource stream.
    Bulk {
        control: crate::BulkControl,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum Reply {
    Ok(Value),
    Error(RpcError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcError {
    pub code: RpcErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RpcErrorCode {
    InvalidRequest,
    MethodNotFound,
    Unauthorized,
    Gone,
    Conflict,
    Cancelled,
    DeadlineExceeded,
    ResourceExhausted,
    Internal,
    Incompatible,
}

/// Declared once by the capability/API owner, consumed by dispatch and clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodSpec {
    pub name: &'static str,
    pub scope: MethodScope,
    pub timeout_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodScope {
    Recovery,
    LocalRepair,
    Workspace,
    WorkspaceHost,
    ExternalApi,
}

/// One declared wire method. These codecs are pure; connection admission,
/// request ID allocation, framing, deadlines and cancellation belong to callers.
///
/// ```
/// use cate_protocol::{RpcMethod, DocumentSubscriptionRequest, Message, document_rpc};
/// let request = document_rpc::Subscribe::request(1, &DocumentSubscriptionRequest { subscription: 7 }).unwrap();
/// assert!(matches!(request, Message::Request { id: 1, method, .. } if method == "document.subscribe"));
/// ```
///
/// Parameter types are checked before serialization:
/// ```compile_fail
/// use cate_protocol::{RpcMethod, DocumentPollRequest, document_rpc};
/// let poll = DocumentPollRequest { subscription: 1, after: 0 };
/// document_rpc::Subscribe::request(1, &poll).unwrap();
/// ```
/// Reply types are checked before serialization:
/// ```compile_fail
/// use cate_protocol::{RpcMethod, document_rpc};
/// document_rpc::ReleaseBulk::reply(&42_u64).unwrap();
/// ```
pub trait RpcMethod {
    type Params: Serialize + serde::de::DeserializeOwned;
    type Output: Serialize + serde::de::DeserializeOwned;
    const SPEC: MethodSpec;

    fn request(id: u64, params: &Self::Params) -> Result<Message, serde_json::Error> {
        Ok(Message::Request {
            id,
            method: Self::SPEC.name.into(),
            params: serde_json::to_value(params)?,
        })
    }
    fn decode_params(value: Value) -> Result<Self::Params, serde_json::Error> {
        serde_json::from_value(value)
    }
    fn reply(output: &Self::Output) -> Result<Reply, serde_json::Error> {
        serde_json::to_value(output).map(Reply::Ok)
    }
    fn decode_output(value: Value) -> Result<Self::Output, serde_json::Error> {
        serde_json::from_value(value)
    }
}

// Keep declaration syntax inside the protocol crate. Owners declare types and
// metadata together; transport still validates custom service catalogs at boot.
macro_rules! methods {
    (include [$($variant:ident : $included:ty),* $(,)?]; $(
        $marker:ident, $constant:ident, $name:literal,
        $params:ty => $output:ty, $scope:ident, $timeout:literal;
    )*) => {
        $(
            pub enum $marker {}
            impl crate::RpcMethod for $marker {
                type Params = $params;
                type Output = $output;
                const SPEC: crate::MethodSpec = crate::MethodSpec {
                    name: $name,
                    scope: crate::MethodScope::$scope,
                    timeout_ms: $timeout,
                };
            }
            pub const $constant: &str = <$marker as crate::RpcMethod>::SPEC.name;
        )*
        pub const METHODS: &[crate::MethodSpec] = &[
            $(<$included as crate::RpcMethod>::SPEC,)*
            $(<$marker as crate::RpcMethod>::SPEC,)*
        ];
        /// Typed dispatch input, decoded only after transport admission checks.
        pub enum Call {
            $($variant(<$included as crate::RpcMethod>::Params),)*
            $($marker(<$marker as crate::RpcMethod>::Params),)*
        }
        impl Call {
            /// This pure decoder does not establish caller admission.
            pub fn decode(method: &str, params: serde_json::Value) -> Result<Self, crate::RpcError> {
                let invalid = |_| crate::RpcError {
                    code: crate::RpcErrorCode::InvalidRequest,
                    message: "invalid RPC parameters".into(),
                };
                match method {
                    $(name if name == <$included as crate::RpcMethod>::SPEC.name =>
                        <$included as crate::RpcMethod>::decode_params(params).map(Self::$variant).map_err(invalid),)*
                    $($name => <$marker as crate::RpcMethod>::decode_params(params).map(Self::$marker).map_err(invalid),)*
                    _ => Err(crate::RpcError {
                        code: crate::RpcErrorCode::MethodNotFound,
                        message: "RPC method is not declared".into(),
                    }),
                }
            }
        }

    };
}
pub(crate) use methods;
