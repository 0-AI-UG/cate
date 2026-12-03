use crate::{BulkResourceError, BulkSession, bulk_resources::TunnelClaim};
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, tunnel_rpc::Open};
use cate_transport::{NegotiatedConnection, TunnelChannel};
use std::{future::Future, io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};

pub(crate) fn open_tunnel(scope: Option<&BulkSession>, params: serde_json::Value) -> Reply {
    let Ok(request) = Open::decode_params(params) else {
        return failure(RpcErrorCode::InvalidRequest, "expected a nonzero TCP port");
    };
    let Some(scope) = scope else {
        return failure(
            RpcErrorCode::Unauthorized,
            "tunnel requires an admitted resource route",
        );
    };
    match scope.issue_tunnel(request.port) {
        Ok(ticket) => Open::reply(&ticket).expect("tunnel ticket serializes"),
        Err(BulkResourceError::Capacity) => failure(
            RpcErrorCode::ResourceExhausted,
            "loopback tunnel capacity reached",
        ),
        Err(BulkResourceError::Closed) => failure(RpcErrorCode::Gone, "workspace stopped"),
        Err(_) => failure(
            RpcErrorCode::Internal,
            "could not issue loopback tunnel ticket",
        ),
    }
}

fn failure(code: RpcErrorCode, message: &str) -> Reply {
    Reply::Error(RpcError {
        code,
        message: message.into(),
    })
}

pub(super) async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    connection: NegotiatedConnection<S>,
    mut grant: TunnelClaim,
    stopped: impl Future<Output = ()>,
) -> io::Result<()> {
    let port = grant.port();
    let (reader, writer) = connection.into_parts();
    let mut channel = TunnelChannel::from_parts(reader, writer)?;
    tokio::select! {
        biased;
        () = grant.cancelled() => Ok(()),
        () = stopped => Ok(()),
        result = async {
            let socket = crate::workspace::tunnel::connect(port).await?;
            timeout(Duration::from_secs(2), channel.send_ready()).await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "tunnel ready deadline"))??;
            channel.forward(socket).await
        } => result,
    }
}
