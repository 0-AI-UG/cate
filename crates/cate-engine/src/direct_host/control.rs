use super::{output_directory, write_invitation};
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcMethod, VersionInfo, pairing::DirectInvitation,
    runtime_rpc as rpc,
};
use cate_transport::{
    Frame, FrameReader, FrameWriter, LocalClientStream, NegotiatedConnection, connect_local,
};
use std::{
    error::Error,
    net::IpAddr,
    num::NonZeroU64,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    time::{Instant, timeout_at},
};

#[derive(clap::Subcommand)]
pub(crate) enum Operation {
    /// Show the current public Direct access state.
    Status,
    /// Export a short-lived invitation to an existing owner-private directory.
    /// Running it confirms that whoever redeems the invitation gains
    /// workspace access as this machine user.
    Invite {
        #[arg(long)]
        invitation_dir: PathBuf,
        #[arg(long)]
        advertised_ip: Option<IpAddr>,
    },
    /// Cancel the exact pending invitation shown by a status observation.
    Cancel { epoch: String, id: NonZeroU64 },
    /// Retire this device's grant and disconnect its network sessions.
    Revoke { device_key: String },
}

pub(crate) fn run_control(
    root: Option<&Path>,
    data_root: &Path,
    operation: Operation,
) -> Result<(), Box<dyn Error>> {
    let (directory, socket) = match root {
        Some(root) => {
            let config = cate_engine::EngineConfig::new(root, data_root)?;
            (
                config.runtime.directory().to_owned(),
                config.runtime.socket(),
            )
        }
        None => {
            let socket = crate::machine::socket(data_root)?;
            let directory = socket.parent().expect("machine directory").to_owned();
            (directory, socket)
        }
    };
    let public_key = cate_engine::read_direct_host_key(&directory)?;
    let output = match &operation {
        Operation::Invite { invitation_dir, .. } => Some(output_directory(invitation_dir)?),
        _ => None,
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let deadline = Instant::now() + Duration::from_secs(10);
            let result: Result<(), Box<dyn Error>> = timeout_at(deadline, async {
                let peer = ClientDeclaration {
                    kind: Default::default(),
                    public_key: public_key.to_vec(),
                    name: "Direct host administration".into(),
                    features: Vec::new(),
                };
                let connection = NegotiatedConnection::connect_client(
                    connect_local(&socket).await?,
                    VersionInfo::default(),
                    peer,
                    deadline,
                )
                .await?;
                let (reader, writer) = connection.into_parts();
                let mut session = Control {
                    reader,
                    writer,
                    id: 0,
                };
                let status = session.call::<rpc::DirectAccess>(&()).await?;
                match operation {
                    Operation::Status => println!("{}", serde_json::to_string(&status)?),
                    Operation::Invite { advertised_ip, .. } => {
                        let issued = session
                            .call::<rpc::InviteDirectDevice>(&rpc::DirectInviteRequest {
                                epoch: status.epoch,
                                acknowledged: true,
                                advertised_ip,
                            })
                            .await?;
                        let invitation = DirectInvitation::from_code(&issued.code)?;
                        write_invitation(&output.expect("invitation output"), &invitation)?;
                        println!(r#"{{"exported":true}}"#);
                    }
                    Operation::Revoke { device_key } => {
                        let revoked = session
                            .call::<rpc::RevokeDirectDevice>(&rpc::DirectRevokeRequest {
                                epoch: status.epoch,
                                device_key,
                            })
                            .await?;
                        println!("{}", serde_json::json!({"revoked": revoked}));
                    }
                    Operation::Cancel { epoch, id } => {
                        let cancelled = session
                            .call::<rpc::CancelDirectInvitation>(
                                &rpc::DirectCancelInvitationRequest {
                                    epoch: cate_model::EpochId::new(epoch)?,
                                    id,
                                },
                            )
                            .await?;
                        println!("{}", serde_json::json!({"cancelled": cancelled}));
                    }
                }
                Ok(())
            })
            .await?;
            result
        })
}

struct Control {
    reader: FrameReader<ReadHalf<LocalClientStream>>,
    writer: FrameWriter<WriteHalf<LocalClientStream>>,
    id: u64,
}

impl Control {
    async fn call<M: RpcMethod>(
        &mut self,
        params: &M::Params,
    ) -> Result<M::Output, Box<dyn Error>> {
        self.id += 1;
        self.writer
            .enqueue(&Frame::Control(M::request(self.id, params)?))?;
        self.writer.flush().await?;
        match self.reader.next_frame().await? {
            Some(Frame::Control(Message::Response {
                id,
                reply: Reply::Ok(value),
            })) if id == self.id => Ok(M::decode_output(value)?),
            Some(Frame::Control(Message::Response {
                id,
                reply: Reply::Error(error),
            })) if id == self.id => {
                Err(format!("Direct host request failed ({:?})", error.code).into())
            }
            _ => Err("Direct host returned an unexpected response".into()),
        }
    }
}
