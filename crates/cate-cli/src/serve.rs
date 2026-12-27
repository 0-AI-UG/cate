//! `cate serve [<folder>...] [--connect] [--json]` (Electron `cli/serve.ts`):
//! reach this machine's daemon through the `cate-engine` installed beside this
//! `cate`, starting it when nothing answers.
//!
//! It then does what Share does in the app: adds each folder as a trusted
//! workspace, turns network access on and prints a pairing code. Running it by
//! hand is the person's confirmation.
use cate_foundation::SigningKey;
use cate_protocol::{
    ClientDeclaration, Compatibility, Message, Reply, RpcMethod, VersionInfo,
    pairing::{PAIRING_WEB_LINK, format_direct_device_key},
    runtime_rpc as rpc, trust_rpc as trust,
    workspaces_rpc::{self as workspaces, AddOutcome},
};
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection};
use qrcodegen::{QrCode, QrCodeEcc};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    time::{Instant, timeout_at},
};

/// Legacy EXIT_ENV: the installation or environment is missing.
const EXIT_ENVIRONMENT: u8 = 3;
/// Time for the bridge to start a runtime and negotiate.
const READY: Duration = Duration::from_secs(30);
/// Time for all requests after that, and for Cate Connect to answer within it.
const REQUESTS: Duration = Duration::from_secs(30);
const REGISTER: Duration = Duration::from_secs(10);
/// How long a code works (the runtime's invitation lifetime).
const CODE_LIFETIME: Duration = Duration::from_secs(120);

pub(super) fn command() -> clap::Command {
    use clap::{Arg, ArgAction};
    clap::Command::new("serve")
        .about("Serve this machine to paired devices and print a pairing code")
        .arg(
            Arg::new("folder")
                .value_name("FOLDER")
                .action(ArgAction::Append)
                .value_parser(clap::value_parser!(PathBuf))
                .help("A folder to add as a workspace, trusted"),
        )
        .arg(
            Arg::new("connect")
                .long("connect")
                .action(ArgAction::SetTrue)
                .help("Serve through Cate Connect instead of the same network only"),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print the pairing details as one JSON line instead of a QR code"),
        )
}

pub(super) fn run(args: &clap::ArgMatches) -> ExitCode {
    if std::env::var_os("CATE_TOKEN").is_some() || std::env::var_os("CATE_SOCKET").is_some() {
        eprintln!(
            "cate serve can't run inside a Cate terminal; share this machine from the app instead"
        );
        return ExitCode::FAILURE;
    }
    let folders = match std::env::current_dir() {
        Ok(cwd) => args
            .get_many::<PathBuf>("folder")
            .into_iter()
            .flatten()
            .map(|folder| cwd.join(folder))
            .collect::<Vec<_>>(),
        Err(error) => {
            eprintln!("cate serve: {error}");
            return ExitCode::FAILURE;
        }
    };
    let engine = match std::env::current_exe() {
        Ok(exe) => exe.with_file_name("cate-engine"),
        Err(error) => {
            eprintln!("cate serve: {error}");
            return ExitCode::from(EXIT_ENVIRONMENT);
        }
    };
    if !engine.is_file() {
        eprintln!(
            "cate serve: the Cate runtime is not installed next to this cate ({} is missing)",
            engine.display()
        );
        return ExitCode::from(EXIT_ENVIRONMENT);
    }
    let data_root = match data_root() {
        Ok(root) => root,
        Err(problem) => {
            eprintln!("cate serve: {problem}");
            return ExitCode::from(EXIT_ENVIRONMENT);
        }
    };
    let shared = match reach_machine(&engine, &folders, &data_root, args.get_flag("connect")) {
        Ok(shared) => shared,
        Err(problem) => {
            eprintln!("cate serve: {problem}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(problem) = shared.problem {
        eprintln!("cate serve: {problem}");
    }
    match print(&shared, args.get_flag("json")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cate serve: {error}");
            ExitCode::FAILURE
        }
    }
}

struct Shared {
    /// The folders added, as the machine names them.
    folders: Vec<String>,
    code: String,
    expires_at: u128,
    /// Why devices elsewhere cannot use the code yet.
    problem: Option<&'static str>,
}

fn print(shared: &Shared, json: bool) -> io::Result<()> {
    use std::io::Write;
    let uri = format!("{PAIRING_WEB_LINK}{}", shared.code);
    let mut out = io::stdout().lock();
    if json {
        return writeln!(
            out,
            "{}",
            serde_json::json!({
                "folders": shared.folders,
                "uri": uri,
                "code": shared.code,
                "expiresAt": shared.expires_at,
            })
        );
    }
    let qr = QrCode::encode_text(&uri, QrCodeEcc::Low).map_err(io::Error::other)?;
    let with = if shared.folders.is_empty() {
        String::new()
    } else {
        format!(" with {}", shared.folders.join(", "))
    };
    writeln!(
        out,
        "Serving this machine{with}\nScan this code in Cate to pair a device:\n\n{}\nOr type the pairing code: {}\nIt works once and expires in {} minutes.",
        picture(&qr),
        shared.code,
        CODE_LIFETIME.as_secs() / 60,
    )
}

/// Two rows of the code to a line of text, light on the terminal's background
/// in either theme, with the quiet border scanners need.
fn picture(qr: &QrCode) -> String {
    const BORDER: i32 = 2;
    let edge = qr.size() + BORDER;
    let mut text = String::new();
    for y in (-BORDER..edge).step_by(2) {
        text.push_str("\x1b[30;107m");
        for x in -BORDER..edge {
            text.push(match (qr.get_module(x, y), qr.get_module(x, y + 1)) {
                (true, true) => '\u{2588}',
                (true, false) => '\u{2580}',
                (false, true) => '\u{2584}',
                (false, false) => ' ',
            });
        }
        text.push_str("\x1b[0m\n");
    }
    text
}

/// The device data root the packaged desktop uses, or the injected one.
fn data_root() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("CATE_DESKTOP_DATA_ROOT") {
        let root = PathBuf::from(root);
        return if root.is_absolute() {
            Ok(root)
        } else {
            Err("CATE_DESKTOP_DATA_ROOT must be absolute".into())
        };
    }
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if home.is_absolute() => Ok(home.join(".cate/native")),
        _ => Err("HOME must be an absolute directory".into()),
    }
}

/// One `cate-engine bridge` and the end of the socket pair it carries.
struct Bridge {
    child: std::process::Child,
    stream: Option<std::os::unix::net::UnixStream>,
}

impl Bridge {
    fn start(engine: &Path, data_root: &Path) -> Result<Self, String> {
        use std::os::unix::net::UnixStream;
        let (ours, theirs) = UnixStream::pair().map_err(|error| error.to_string())?;
        let stdout = theirs.try_clone().map_err(|error| error.to_string())?;
        let child = Command::new(engine)
            .arg("bridge")
            .arg("--data-root")
            .arg(data_root)
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
            .stdout(Stdio::from(std::os::fd::OwnedFd::from(stdout)))
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("starting {}: {error}", engine.display()))?;
        Ok(Self {
            child,
            stream: Some(ours),
        })
    }

    /// What the bridge said, once it can end.
    fn diagnostics(&mut self) -> Option<String> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let mut text = String::new();
        if let Some(mut stderr) = self.child.stderr.take() {
            let _ = stderr.read_to_string(&mut text);
        }
        text.lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().trim_start_matches("cate-engine: ").to_owned())
    }

    fn explain(&mut self, failure: Failure) -> String {
        match failure {
            Failure::Refused(message) => message,
            Failure::Lost(error) => self
                .diagnostics()
                .unwrap_or_else(|| format!("the runtime bridge ended ({error})")),
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // Its client closed, which ends it. The daemon keeps running.
        drop(self.stream.take());
        let _ = self.child.wait();
    }
}

fn reach_machine(
    engine: &Path,
    folders: &[PathBuf],
    data_root: &Path,
    anywhere: bool,
) -> Result<Shared, String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data_root)
        .map_err(|error| format!("creating {}: {error}", data_root.display()))?;
    let folders = folders
        .iter()
        .map(|folder| {
            folder
                .canonicalize()
                .map_err(|error| format!("{}: {error}", folder.display()))?
                .into_os_string()
                .into_string()
                .map_err(|_| "a folder's name is not text".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    // A key of this run only: Cate serve is no device of the machine.
    let (key, _) = SigningKey::generate().map_err(|error| error.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let mut machine = Bridge::start(engine, data_root)?;
    let stream = machine.stream.take().expect("a new bridge");
    let shared = runtime.block_on(async {
        let mut control = Runtime::connect(stream, &key, None).await?;
        let mut added = Vec::new();
        for root in &folders {
            match control
                .call::<workspaces::Add>(&workspaces::AddWorkspace { root: root.clone() })
                .await?
            {
                AddOutcome::Added { id } => added.push(id),
                AddOutcome::Refused { refusal } => {
                    return Err(Failure::Refused(refusal.to_string()));
                }
            }
        }
        for id in added {
            let mut bridge = Bridge::start(engine, data_root).map_err(Failure::Refused)?;
            let stream = bridge.stream.take().expect("a new bridge");
            let trusted = async {
                Runtime::connect(stream, &key, Some(id))
                    .await?
                    .trust()
                    .await
            }
            .await;
            if let Err(failure) = trusted {
                return Err(Failure::Refused(bridge.explain(failure)));
            }
        }
        let shared = control.share(anywhere).await;
        if let Some(device_key) = format_direct_device_key(key.public_key())
            && let Ok(access) = control.call::<rpc::DirectAccess>(&()).await
        {
            let forget = rpc::DirectRevokeRequest {
                epoch: access.epoch,
                device_key,
            };
            // The runtime may hang up before it answers.
            let _ = control.call::<rpc::RevokeDirectDevice>(&forget).await;
        }
        shared
    });
    let mut shared = shared.map_err(|failure| machine.explain(failure))?;
    shared.folders = folders;
    Ok(shared)
}

enum Failure {
    /// The runtime's answer, for the person.
    Refused(String),
    Lost(io::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Lost(error)
    }
}

/// Where Nearby listens; a development run may name another address.
fn same_network() -> Option<std::net::SocketAddr> {
    match std::env::var("CATE_DESKTOP_SAME_NETWORK_BIND") {
        Ok(bind) => bind.parse().ok(),
        Err(_) => cate_transport::same_network_bind(),
    }
}

struct Runtime {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    last: u64,
    deadline: Instant,
}

impl Runtime {
    /// Speak as `key` to the machine, or into its workspace `id`.
    async fn connect(
        stream: std::os::unix::net::UnixStream,
        key: &SigningKey,
        id: Option<String>,
    ) -> Result<Self, Failure> {
        stream.set_nonblocking(true)?;
        let stream = UnixStream::from_std(stream)?;
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: key.public_key().to_vec(),
            name: String::from("cate serve"),
            features: Vec::new(),
        };
        let deadline = Instant::now() + READY;
        let connection = match id {
            Some(id) => {
                NegotiatedConnection::connect_workspace(
                    stream,
                    VersionInfo::default(),
                    declaration,
                    id,
                    deadline,
                )
                .await?
            }
            None => {
                NegotiatedConnection::connect_client(
                    stream,
                    VersionInfo::default(),
                    declaration,
                    deadline,
                )
                .await?
            }
        };
        if connection.compatibility() != Compatibility::Compatible {
            return Err(Failure::Refused(
                "this machine runs another version of Cate; open it in Cate to update it".into(),
            ));
        }
        let (read, write) = connection.into_parts();
        Ok(Self {
            read,
            write,
            last: 0,
            deadline: Instant::now() + REQUESTS,
        })
    }

    async fn trust(&mut self) -> Result<(), Failure> {
        let trusted = self.call::<trust::Snapshot>(&()).await?;
        if !trusted.trusted {
            self.call::<trust::Change>(&trust::TrustChange {
                expected: trusted.cursor,
                trusted: true,
            })
            .await?;
        }
        Ok(())
    }

    async fn share(&mut self, anywhere: bool) -> Result<Shared, Failure> {
        let bind = if anywhere { None } else { same_network() };
        let mode = match (anywhere, bind) {
            (true, _) => rpc::DirectNetworkMode::Connect,
            (false, Some(bind)) => rpc::DirectNetworkMode::Direct { bind },
            (false, None) => {
                return Err(Failure::Refused(
                    rpc::SameNetworkProblem::NoPrivateAddress.message().into(),
                ));
            }
        };
        let mut network = self.call::<rpc::DirectNetwork>(&()).await?;
        // Devices stay connected where access is as asked already.
        if network.bound.is_none()
            || std::mem::discriminant(&network.mode) != std::mem::discriminant(&mode)
        {
            network = self
                .call::<rpc::SetDirectNetwork>(&rpc::DirectNetworkChange {
                    epoch: network.epoch,
                    expected_revision: network.revision,
                    mode,
                })
                .await?;
        }
        let access = self.call::<rpc::DirectAccess>(&()).await?;
        if let Some(id) = access.pending_invitation_id {
            self.call::<rpc::CancelDirectInvitation>(&rpc::DirectCancelInvitationRequest {
                epoch: access.epoch.clone(),
                id,
            })
            .await?;
        }
        let invited = self
            .call::<rpc::InviteDirectDevice>(&rpc::DirectInviteRequest {
                epoch: access.epoch,
                acknowledged: true,
                advertised_ip: None,
            })
            .await?;
        let expires_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            + CODE_LIFETIME;
        let registered = Instant::now() + REGISTER;
        while network.connect == rpc::ConnectState::Registering && Instant::now() < registered {
            tokio::time::sleep(Duration::from_millis(100)).await;
            network = self.call::<rpc::DirectNetwork>(&()).await?;
        }
        Ok(Shared {
            folders: Vec::new(),
            code: invited.code.clone(),
            expires_at: expires_at.as_millis(),
            problem: network.connect.problem().filter(|_| anywhere),
        })
    }

    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> Result<M::Output, Failure> {
        self.last += 1;
        let id = self.last;
        let request = M::request(id, params).map_err(io::Error::other)?;
        let reply = timeout_at(self.deadline, async {
            self.write.enqueue(&Frame::Control(request))?;
            self.write.flush().await?;
            loop {
                match self.read.next_frame().await? {
                    Some(Frame::Control(Message::Response {
                        id: answered,
                        reply,
                    })) if answered == id => {
                        return Ok(reply);
                    }
                    Some(_) => {}
                    None => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
                }
            }
        })
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        match reply {
            Reply::Error(error) => Err(Failure::Refused(error.message)),
            Reply::Ok(value) => Ok(M::decode_output(value).map_err(io::Error::other)?),
        }
    }
}
