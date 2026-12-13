use cate_foundation::fill_random;
use cate_transport::{
    LocalListener, connect_local,
    machine::{MachineTarget, SshTarget},
};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::SocketAddr,
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{Instant, sleep, timeout_at},
};

const SOCKET_ENV: &str = "CATE_SSH_ASKPASS_SOCKET";
const TOKEN_ENV: &str = "CATE_SSH_ASKPASS_TOKEN";
const TOKEN_LENGTH: usize = 64;
const MAX_PROMPT_BYTES: usize = 16 * 1024;
const MAX_ANSWER_BYTES: usize = 1023;
const HELPER_DEADLINE: Duration = Duration::from_secs(120);
/// Keeps a typed password good while the person picks a folder. Closing the
/// scope ends the connection before that.
const CONTROL_PERSIST: &str = "ControlPersist=600";
/// Legacy `machineCommand`: a host seen for the first time is remembered, an
/// unreachable one gives up, and a dead connection is noticed within 45 s.
const CONNECTION_OPTIONS: [&str; 4] = [
    "StrictHostKeyChecking=accept-new",
    "ConnectTimeout=15",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
];

/// Owns a private prompt endpoint for one SSH target. The shell drives `accept`
/// alongside its machine operations and drops this owner when that scope closes.
pub struct SshAskpass {
    listener: LocalListener,
    client: SshAskpassClient,
}

/// Environment configuration for SSH commands using a live prompt endpoint.
#[derive(Clone)]
pub struct SshAskpassClient(Arc<ClientSettings>);

impl PartialEq for SshAskpassClient {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SshAskpassClient {}

struct ClientSettings {
    socket: PathBuf,
    helper: PathBuf,
    target: SshTarget,
    token: String,
    control: Option<SshControl>,
    closed: AtomicBool,
}

struct SshControl {
    path: PathBuf,
    argument: String,
    directory_id: (u64, u64),
}

impl SshAskpass {
    /// The caller prepares the private socket directory and injects the trusted
    /// native desktop executable, which also serves as the askpass helper.
    pub fn bind(socket: PathBuf, helper: PathBuf, target: SshTarget) -> io::Result<Self> {
        if !helper.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SSH askpass helper must be absolute",
            ));
        }
        let mut random = [0; TOKEN_LENGTH / 2 + 8];
        fill_random(&mut random)?;
        let (token, nonce) = random.split_at(TOKEN_LENGTH / 2);
        let token = token.iter().map(|byte| format!("{byte:02x}")).collect();
        let listener = LocalListener::bind(&socket)?;
        let control = SshControl::new(&socket, nonce);
        Ok(Self {
            listener,
            client: SshAskpassClient(Arc::new(ClientSettings {
                socket,
                helper,
                target,
                token,
                control,
                closed: AtomicBool::new(false),
            })),
        })
    }

    pub fn client(&self) -> SshAskpassClient {
        self.client.clone()
    }

    /// Close the local SSH master after its workspace commands have stopped.
    /// If a desktop exits without calling this, OpenSSH bounds idle persistence.
    pub async fn close(self, launcher: &Path, deadline: Instant) -> io::Result<()> {
        self.client.0.closed.store(true, Ordering::Release);
        let Some(control) = &self.client.0.control else {
            return Ok(());
        };
        if !control.socket_exists()? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(deadline_error());
        }
        let mut child = tokio::process::Command::new(launcher)
            .args([
                "-o",
                "ControlMaster=no",
                "-S",
                &control.argument,
                "-O",
                "exit",
                "--",
                &self.client.0.target.destination,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let status = timeout_at(deadline, child.wait())
            .await
            .map_err(|_| deadline_error())??;
        if status.success() || !control.socket_exists()? {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "SSH control command exited with {status}"
        )))
    }

    /// Receive a bounded prompt from the helper on this private endpoint.
    pub async fn accept(&self, deadline: Instant) -> io::Result<SshPrompt> {
        timeout_at(deadline, async {
            let mut stream = self.listener.accept().await?;
            let mut token = [0; TOKEN_LENGTH];
            stream.read_exact(&mut token).await?;
            if token != self.client.0.token.as_bytes() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "invalid SSH askpass token",
                ));
            }
            let kind = match stream.read_u8().await? {
                0 => SshPromptKind::Input,
                1 => SshPromptKind::Confirm,
                2 => SshPromptKind::Notice,
                _ => return Err(invalid_message()),
            };
            let text = read_text(&mut stream, MAX_PROMPT_BYTES).await?;
            Ok(SshPrompt { stream, kind, text })
        })
        .await
        .map_err(|_| deadline_error())?
    }
}

impl Drop for SshAskpass {
    fn drop(&mut self) {
        self.client.0.closed.store(true, Ordering::Release);
    }
}

impl SshControl {
    fn new(askpass_socket: &Path, nonce: &[u8]) -> Option<Self> {
        let directory = askpass_socket.parent()?.canonicalize().ok()?;
        let metadata = fs::symlink_metadata(&directory).ok()?;
        let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = directory.join(format!("s{suffix}"));
        // OpenSSH adds a dot and a 16-character token before publishing its socket.
        SocketAddr::from_pathname(path.with_extension("0000000000000000")).ok()?;
        let text = path.to_str()?;
        if text.contains('$') || text.contains(char::is_control) {
            return None;
        }
        let argument = text.replace('%', "%%");
        Some(Self {
            path,
            argument,
            directory_id: (metadata.dev(), metadata.ino()),
        })
    }

    fn socket_exists(&self) -> io::Result<bool> {
        let directory = fs::symlink_metadata(self.path.parent().expect("SSH control directory"))?;
        let user = rustix::process::geteuid().as_raw();
        if !directory.is_dir()
            || directory.uid() != user
            || directory.mode() & 0o777 != 0o700
            || (directory.dev(), directory.ino()) != self.directory_id
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SSH control directory changed",
            ));
        }
        match fs::symlink_metadata(&self.path) {
            Ok(socket)
                if socket.file_type().is_socket()
                    && socket.uid() == user
                    && socket.mode() & 0o777 == 0o600 =>
            {
                Ok(true)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid SSH control socket",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

impl SshAskpassClient {
    pub(crate) fn configure(
        &self,
        target: &MachineTarget,
        command: &mut Command,
    ) -> io::Result<()> {
        let MachineTarget::Ssh(ssh) = target else {
            return Ok(());
        };
        if ssh != &self.0.target {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SSH askpass belongs to another target",
            ));
        }
        if self.0.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "SSH prompt scope is closed",
            ));
        }
        command
            .env("SSH_ASKPASS", &self.0.helper)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env_remove("SSH_ASKPASS_PROMPT")
            .env(SOCKET_ENV, &self.0.socket)
            .env(TOKEN_ENV, &self.0.token);
        Ok(())
    }
}

pub(crate) fn machine_command(
    target: &MachineTarget,
    launcher: &Path,
    bootstrap: &str,
    args: &[&str],
    askpass: Option<&SshAskpassClient>,
) -> io::Result<tokio::process::Command> {
    let mut command = target.command(launcher, bootstrap, args)?;
    if let Some(askpass) = askpass {
        if matches!(target, MachineTarget::Ssh(_)) {
            let mut shared = Command::new(command.get_program());
            if let Some(control) = &askpass.0.control {
                control.socket_exists()?;
                shared.args([
                    "-o",
                    "ControlMaster=auto",
                    "-o",
                    CONTROL_PERSIST,
                    "-S",
                    &control.argument,
                ]);
            }
            for option in CONNECTION_OPTIONS {
                shared.args(["-o", option]);
            }
            shared.args(command.get_args());
            command = shared;
        }
        askpass.configure(target, &mut command)?;
    }
    Ok(command.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshPromptKind {
    Input,
    Confirm,
    Notice,
}

/// An unanswered SSH prompt. Dropping the prompt cancels the helper request.
pub struct SshPrompt {
    stream: UnixStream,
    kind: SshPromptKind,
    text: String,
}

impl SshPrompt {
    pub fn kind(&self) -> SshPromptKind {
        self.kind
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Wait for the helper to go away so the shell can withdraw its prompt.
    pub async fn withdrawn(&mut self) -> io::Result<()> {
        match self.stream.read(&mut [0]).await? {
            0 => Ok(()),
            _ => Err(invalid_message()),
        }
    }

    /// Send one prompt response. SSH receives it through the helper's stdout.
    pub async fn answer(mut self, answer: &str, deadline: Instant) -> io::Result<()> {
        if !valid_answer(answer) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid SSH askpass answer",
            ));
        }
        timeout_at(deadline, write_text(&mut self.stream, answer))
            .await
            .map_err(|_| deadline_error())?
    }
}

/// Dispatch the native desktop binary when system SSH invokes it as askpass.
#[doc(hidden)]
pub fn run_ssh_askpass_helper() -> Option<ExitCode> {
    let socket = env::var_os(SOCKET_ENV)?;
    Some(match helper(Path::new(&socket)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    })
}

fn helper(socket: &Path) -> io::Result<()> {
    let token = env::var(TOKEN_ENV).map_err(|_| invalid_message())?;
    let mut args = env::args_os().skip(1);
    let text = args
        .next()
        .and_then(|arg| arg.into_string().ok())
        .ok_or_else(invalid_message)?;
    if args.next().is_some()
        || token.len() != TOKEN_LENGTH
        || !token.bytes().all(|byte| byte.is_ascii_hexdigit())
        || text.len() > MAX_PROMPT_BYTES
    {
        return Err(invalid_message());
    }
    let parent = rustix::process::getppid()
        .filter(|pid| pid.as_raw_pid() > 1)
        .ok_or_else(invalid_message)?;
    let kind = match env::var("SSH_ASKPASS_PROMPT").as_deref() {
        Ok("confirm") => 1,
        Ok("none") => 2,
        _ => 0,
    };
    let answer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let deadline = Instant::now() + HELPER_DEADLINE;
            tokio::select! {
                result = timeout_at(deadline, async {
                    let mut stream = connect_local(socket).await?;
                    stream.write_all(token.as_bytes()).await?;
                    stream.write_u8(kind).await?;
                    write_text(&mut stream, &text).await?;
                    read_text(&mut stream, MAX_ANSWER_BYTES).await
                }) => result.map_err(|_| deadline_error())?,
                () = async {
                    while rustix::process::getppid() == Some(parent) {
                        sleep(Duration::from_millis(100)).await;
                    }
                } => Err(io::Error::new(io::ErrorKind::Interrupted, "SSH command exited")),
            }
        })?;
    if !valid_answer(&answer) {
        return Err(invalid_message());
    }
    let mut output = io::stdout().lock();
    output.write_all(answer.as_bytes())?;
    output.write_all(b"\n")?;
    output.flush()
}

async fn read_text(stream: &mut UnixStream, limit: usize) -> io::Result<String> {
    let length = stream.read_u32().await? as usize;
    if length > limit {
        return Err(invalid_message());
    }
    let mut data = vec![0; length];
    stream.read_exact(&mut data).await?;
    String::from_utf8(data).map_err(|_| invalid_message())
}

async fn write_text(stream: &mut UnixStream, text: &str) -> io::Result<()> {
    stream.write_u32(text.len() as u32).await?;
    stream.write_all(text.as_bytes()).await
}

fn valid_answer(text: &str) -> bool {
    text.len() <= MAX_ANSWER_BYTES && !text.contains(['\r', '\n', '\0'])
}

fn invalid_message() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid SSH askpass message")
}

fn deadline_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "SSH askpass deadline")
}
