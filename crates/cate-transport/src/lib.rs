//! Shared framing for local, bridged and network protocol connections.
mod framing;
pub use framing::{Decoder, Frame, FrameError, FrameLimits, encode};
mod bulk;
pub use bulk::{BulkChannel, BulkTransferLimits, receive_bulk, receive_bulk_and_commit, send_bulk};
mod stream;
pub use stream::{FrameReader, FrameWriter};
mod tunnel;
pub use tunnel::TunnelChannel;
mod negotiation;
pub use negotiation::{Greeting, NegotiatedConnection};
mod direct;
#[cfg(target_os = "macos")]
pub mod local_discovery;
pub use direct::{
    DirectBulkStream, DirectConnection, DirectDialer, DirectIdentity, DirectListener,
    DirectPairingAttempt, DirectPairingListener, DirectStream, same_network_bind,
};
mod network;
mod relay;
pub mod rendezvous;
mod tls;
pub use network::{
    MACHINE_OFFLINE, NO_WAY_THROUGH, Nearby, NetworkReader, NetworkResources, NetworkSession,
    NetworkWorkspaceEndpoint, NetworkWriter, PendingAddress, SERVICE_FAILED, SERVICE_UNREACHABLE,
    WorkspaceRelay, WorkspaceRendezvous, bulk_channel, call as call_method, discovery_hint, no_way,
    pairing_failure, redeem_anywhere, service_failure, tunnel_channel,
};
pub use relay::admission::{RelayLeg, RelayRouteAdmission, open_relay_route};
pub use relay::mux as relay_mux;
pub use relay::pairing::{RelayPairingAttempt, accept_relay_pairing, pair_relay};
pub use relay::{
    RelayStream, accept_relay, accept_relay_mux, connect_relay, connect_relay_bulk,
    connect_relay_mux, forward_relay, greet_relay, greet_relay_mux,
};
pub mod machine;
pub mod push;
mod rpc;
pub use rpc::{Admission, RpcRequest, RpcResponse, RpcService, RpcSession};
#[cfg(unix)]
mod local;
#[cfg(unix)]
pub use local::{LocalAddress, LocalClientStream, LocalListener, connect_local};
#[cfg(unix)]
mod local_launcher;
#[cfg(unix)]
pub use local_launcher::{
    LocalLaunchSlot, connect_or_launch_local, local_runtime_gone, probe_local_runtime,
};
