use crate::FixtureProcess;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
    workspaces_rpc::{self as rpc, AddOutcome},
};
use cate_transport::{Frame, LocalAddress, NegotiatedConnection, connect_local};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use tokio::time::{Duration, Instant, timeout};

/// The one daemon of an isolated data root, ended with the test.
pub struct FixtureDaemon {
    process: FixtureProcess,
    socket: PathBuf,
}

impl FixtureDaemon {
    /// Start the engine of `CATE_TEST_ENGINE` on `data_root`, with an empty
    /// environment and a home beside the data. `prepare` adds its options,
    /// such as the shell of its terminals.
    pub async fn start(data_root: &Path, prepare: impl FnOnce(&mut Command)) -> io::Result<Self> {
        let engine = std::env::var_os("CATE_TEST_ENGINE")
            .ok_or_else(|| io::Error::other("CATE_TEST_ENGINE names no fixture engine"))?;
        let home = data_root.with_file_name("home");
        fs::create_dir_all(&home)?;
        let mut command = Command::new(engine);
        command
            .arg("serve")
            .arg("--data-root")
            .arg(data_root)
            .env_clear()
            .env("HOME", &home)
            .current_dir(&home);
        prepare(&mut command);
        let mut process = FixtureProcess::spawn(&mut command)?;
        let ready = process.read_json("").await?;
        let socket = ready["socket"]
            .as_str()
            .ok_or_else(|| io::Error::other("the daemon named no socket"))?
            .into();
        Ok(Self { process, socket })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    pub fn id(&self) -> u32 {
        self.process.id()
    }

    /// Put `folder` on the machine's list and give where its workspace is.
    pub async fn add(&self, folder: &Path) -> io::Result<LocalAddress> {
        let root = folder
            .canonicalize()?
            .into_os_string()
            .into_string()
            .map_err(|_| io::Error::other("unsupported folder name"))?;
        let deadline = Instant::now() + Duration::from_secs(20);
        let connection = NegotiatedConnection::connect_client(
            connect_local(&self.socket).await?,
            VersionInfo::default(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![0xfd; 44],
                name: "a fixture".into(),
                features: Vec::new(),
            },
            deadline,
        )
        .await?;
        let (mut read, mut write) = connection.into_parts();
        let request =
            rpc::Add::request(1, &rpc::AddWorkspace { root }).map_err(io::Error::other)?;
        write
            .enqueue(&Frame::Control(request))
            .map_err(io::Error::other)?;
        write.flush().await.map_err(io::Error::other)?;
        let reply = timeout(Duration::from_secs(20), async {
            loop {
                match read.next_frame().await.map_err(io::Error::other)? {
                    Some(Frame::Control(Message::Response { id: 1, reply })) => return Ok(reply),
                    Some(_) => {}
                    None => return Err(io::Error::other("the daemon hung up")),
                }
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no answer to workspaces.add"))??;
        let Reply::Ok(value) = reply else {
            return Err(io::Error::other(format!("workspaces.add: {reply:?}")));
        };
        match rpc::Add::decode_output(value).map_err(io::Error::other)? {
            AddOutcome::Added { id } => {
                Ok(LocalAddress::workspace_of_machine(self.socket.clone(), id))
            }
            AddOutcome::Refused { refusal } => Err(io::Error::other(refusal.to_string())),
        }
    }

    /// End it on purpose and wait until it did.
    pub async fn stop(&mut self) -> io::Result<()> {
        self.terminate()?;
        self.process.wait().await?;
        Ok(())
    }

    fn terminate(&self) -> io::Result<()> {
        Command::new("/bin/kill")
            .arg(self.process.id().to_string())
            .status()?;
        Ok(())
    }
}

/// A daemon that serves one folder: what most tests of a workspace need.
pub async fn daemon_with_folder(
    data_root: &Path,
    folder: &Path,
    prepare: impl FnOnce(&mut Command),
) -> io::Result<(FixtureDaemon, LocalAddress)> {
    let daemon = FixtureDaemon::start(data_root, prepare).await?;
    let address = daemon.add(folder).await?;
    Ok((daemon, address))
}

impl Drop for FixtureDaemon {
    /// Asked first, so it ends what it started; killed after a while.
    fn drop(&mut self) {
        if self.process.exited() || self.terminate().is_err() {
            return;
        }
        let started = std::time::Instant::now();
        while !self.process.exited() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
