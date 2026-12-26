use cate_client::{
    DocumentBulkFetch, DocumentBulkUpload, FileBulkFetch, ScreenBulkFetch, TerminalTextBulkFetch,
};
use cate_protocol::{
    BulkHandle, ClientDeclaration, Compatibility, Message, Reply, RpcMethod, VersionInfo,
    document_rpc::{MAX_DOCUMENT_BULK_BYTES, MAX_DOCUMENT_UPLOAD_BYTES},
    machine_folders::canonical_machine_path,
    pairing::DirectInvitation,
    runtime_rpc::WorkspaceLocation,
    terminal_rpc::MAX_TERMINAL_TEXT_BYTES,
    terminal_screen::MAX_PACKET_BYTES,
    workspaces_rpc,
};
use cate_transport::{
    BulkChannel, BulkTransferLimits, DirectConnection, DirectDialer, DirectIdentity, DirectStream,
    Frame, FrameReader, FrameWriter, NegotiatedConnection,
};
use std::{future::pending, io, net::SocketAddr, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    time::{Instant, timeout_at},
};

const BULK_IDLE: Duration = Duration::from_secs(5);

/// A parsed invitation whose public fields can be checked before the host
/// consumes the code. Parsing alone does not authorize the indicated binding.
pub struct MobileDirectInvitation(DirectInvitation);

impl MobileDirectInvitation {
    pub fn parse(code: &str) -> io::Result<Self> {
        DirectInvitation::from_code(code)
            .map(Self)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    }

    pub fn workspace_scope(&self) -> [u8; 32] {
        self.0.workspace
    }

    pub fn runtime_pin(&self) -> [u8; 44] {
        self.0.runtime_key
    }

    pub fn workspace_endpoint(&self) -> SocketAddr {
        self.0.direct
    }

    /// Redeem the inspected code with this device. The host binds the key
    /// `identity` authenticates with. Success confirms the grant.
    pub async fn redeem(
        self,
        local: SocketAddr,
        identity: &DirectIdentity,
        deadline: Instant,
    ) -> io::Result<MobileDirectPairing> {
        DirectDialer::redeem_invitation(local, identity, &self.0, deadline).await?;
        Ok(MobileDirectPairing {
            workspace_scope: self.workspace_scope(),
            runtime_pin: self.runtime_pin(),
            device_pin: *identity.public_key(),
            endpoint: self.workspace_endpoint(),
        })
    }
}

/// The public binding to save after the runtime acknowledges a portable invitation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileDirectPairing {
    pub workspace_scope: [u8; 32],
    pub runtime_pin: [u8; 44],
    pub device_pin: [u8; 44],
    pub endpoint: SocketAddr,
}

impl MobileDirectPairing {
    /// Redeem a user-confirmed code with this device. The returned record
    /// contains no invitation secret or private key.
    pub async fn redeem(
        local: SocketAddr,
        identity: &DirectIdentity,
        code: &str,
        deadline: Instant,
    ) -> io::Result<Self> {
        MobileDirectInvitation::parse(code)?
            .redeem(local, identity, deadline)
            .await
    }
}

/// Which workspace of the computer behind `control` to open; None when it is
/// no computer's connection, or of another version, which the session reports.
async fn chosen_workspace(
    control: NegotiatedConnection<DirectStream>,
    deadline: Instant,
) -> io::Result<Option<String>> {
    if control.compatibility() != Compatibility::Compatible {
        return Ok(None);
    }
    let (mut reader, mut writer) = control.into_parts();
    let request = workspaces_rpc::List::request(1, &()).map_err(io::Error::other)?;
    let reply = timeout_at(deadline, async {
        writer.enqueue(&Frame::Control(request))?;
        writer.flush().await?;
        reader.next_frame().await
    })
    .await
    .map_err(|_| deadline_expired())??;
    let Some(Frame::Control(Message::Response { id: 1, reply })) = reply else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid workspace list reply",
        ));
    };
    let Reply::Ok(value) = reply else {
        return Ok(None);
    };
    let listed = workspaces_rpc::List::decode_output(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let chosen = listed
        .choose(None)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "that computer has no workspace"))?;
    Ok(Some(chosen.to_owned()))
}

/// One negotiated Direct transport for the mobile shell's workspace controller.
/// The shell retains its attachment ID and drops this transport on failure or close.
pub struct MobileDirectTransport {
    reader: FrameReader<ReadHalf<DirectStream>>,
    writer: FrameWriter<WriteHalf<DirectStream>>,
    connection: DirectConnection,
    _dialer: DirectDialer,
}

impl MobileDirectTransport {
    pub async fn connect(
        local: SocketAddr,
        identity: &DirectIdentity,
        runtime_pin: [u8; 44],
        endpoint: SocketAddr,
        version: VersionInfo,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<Self> {
        let mut dialer = DirectDialer::bind(local, identity, runtime_pin)?;
        // A computer is asked for its workspaces first, and the session then
        // names one; a folder's own runtime has only its folder.
        let chosen = {
            let (_connection, control) = dialer
                .connect_session(endpoint, version.clone(), declaration.clone(), deadline)
                .await?;
            chosen_workspace(control, deadline).await?
        };
        if chosen.is_some() {
            dialer = dialer.naming(chosen);
        }
        let (connection, control) = dialer
            .connect_session(endpoint, version, declaration, deadline)
            .await?;
        if control.compatibility() != Compatibility::Compatible {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "mobile workspace runtime protocol is incompatible",
            ));
        }
        let (reader, writer) = control.into_parts();
        Ok(Self {
            reader,
            writer,
            connection,
            _dialer: dialer,
        })
    }

    /// Identify the admitted workspace on a dedicated connection. Scene
    /// synchronization opens its own connection and allocates its own IDs.
    pub async fn workspace_folder(mut self, deadline: Instant) -> io::Result<String> {
        let request = WorkspaceLocation::request(1, &()).map_err(io::Error::other)?;
        self.send(vec![request], deadline).await?;
        let Message::Response {
            id: 1,
            reply: Reply::Ok(location),
        } = self.receive(deadline).await?
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid workspace location reply",
            ));
        };
        let folder = WorkspaceLocation::decode_output(location)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "workspace folder is not portable",
                )
            })?;
        if !canonical_machine_path(&folder) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace folder is not canonical",
            ));
        }
        Ok(folder)
    }

    /// Send one batch in wire order. Drop the transport if a write is interrupted.
    pub async fn send(&mut self, messages: Vec<Message>, deadline: Instant) -> io::Result<()> {
        if messages
            .iter()
            .any(|message| !matches!(message, Message::Request { .. } | Message::Cancel { .. }))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid mobile control request",
            ));
        }
        timeout_at(deadline, async {
            for message in messages {
                self.writer.enqueue(&Frame::Control(message))?;
                self.writer.flush().await?;
            }
            Ok(())
        })
        .await
        .map_err(|_| deadline_expired())?
    }

    pub async fn receive(&mut self, deadline: Instant) -> io::Result<Message> {
        match timeout_at(deadline, self.reader.next_frame())
            .await
            .map_err(|_| deadline_expired())??
        {
            Some(Frame::Control(
                message @ (Message::Response { .. } | Message::RuntimeStopped(_)),
            )) => Ok(message),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid mobile control reply",
            )),
            None => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "workspace control stream closed",
            )),
        }
    }

    pub async fn fetch(&self, fetch: &DocumentBulkFetch, deadline: Instant) -> io::Result<Vec<u8>> {
        self.fetch_handle(&fetch.handle, MAX_DOCUMENT_BULK_BYTES, deadline)
            .await
    }

    pub async fn fetch_terminal(
        &self,
        fetch: &ScreenBulkFetch,
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        self.fetch_handle(&fetch.handle, MAX_PACKET_BYTES as u64, deadline)
            .await
    }

    pub async fn fetch_terminal_copy(
        &self,
        fetch: &TerminalTextBulkFetch,
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        self.fetch_handle(&fetch.handle, u64::from(MAX_TERMINAL_TEXT_BYTES), deadline)
            .await
    }

    pub async fn fetch_file(
        &self,
        fetch: &FileBulkFetch,
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        self.fetch_handle(&fetch.handle, u64::from(fetch.max_bytes()), deadline)
            .await
    }

    async fn fetch_handle(
        &self,
        handle: &BulkHandle,
        max_bytes: u64,
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        let (reader, writer) = self
            .connection
            .connect_bulk(handle.clone(), deadline)
            .await?
            .into_parts();
        timeout_at(
            deadline,
            BulkChannel::from_parts(reader, writer)?.receive(
                Vec::new(),
                handle.descriptor.clone(),
                BulkTransferLimits {
                    max_bytes,
                    idle_timeout: BULK_IDLE,
                },
                pending(),
            ),
        )
        .await
        .map_err(|_| deadline_expired())?
    }

    pub async fn upload(&self, upload: &DocumentBulkUpload, deadline: Instant) -> io::Result<()> {
        let (reader, writer) = self
            .connection
            .connect_bulk(upload.handle.clone(), deadline)
            .await?
            .into_parts();
        timeout_at(
            deadline,
            BulkChannel::from_parts(reader, writer)?.send(
                upload.bytes.as_ref(),
                upload.handle.descriptor.clone(),
                BulkTransferLimits {
                    max_bytes: MAX_DOCUMENT_UPLOAD_BYTES,
                    idle_timeout: BULK_IDLE,
                },
                pending(),
            ),
        )
        .await
        .map_err(|_| deadline_expired())??;
        Ok(())
    }
}

fn deadline_expired() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "mobile workspace transport deadline expired",
    )
}
