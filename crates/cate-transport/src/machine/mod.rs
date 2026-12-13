use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

mod ssh_config;
mod ssh_input;
mod wsl;
pub use ssh_config::{SshConfigHost, list_ssh_hosts};
pub use wsl::list_wsl_distributions;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub destination: String,
    pub port: Option<std::num::NonZeroU16>,
    pub identity_file: Option<PathBuf>,
    pub jump: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineTarget {
    Ssh(SshTarget),
    Wsl { distribution: String },
}

impl MachineTarget {
    pub fn system_program(&self) -> &'static str {
        match self {
            Self::Ssh(_) => "ssh",
            Self::Wsl { .. } => "wsl.exe",
        }
    }

    /// The machine as the person knows it.
    pub fn label(&self) -> String {
        match self {
            Self::Ssh(target) => target.destination.clone(),
            Self::Wsl { distribution } => format!("WSL: {distribution}"),
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        match self {
            Self::Ssh(target) => target.validate(),
            Self::Wsl { distribution } if !valid_distribution(distribution) => {
                Err(invalid("invalid WSL distribution"))
            }
            Self::Wsl { .. } => Ok(()),
        }
    }

    /// Build a command with a trusted local launcher and literal Unix remote
    /// arguments. SSH uses the login shell's POSIX argument syntax. WSL uses
    /// exec and keeps each argument distinct.
    pub fn command(&self, launcher: &Path, executable: &str, args: &[&str]) -> io::Result<Command> {
        if !executable.starts_with('/')
            || std::iter::once(executable)
                .chain(args.iter().copied())
                .any(|argument| argument.contains('\0'))
        {
            return Err(invalid("invalid remote executable or arguments"));
        }
        self.validate()?;
        let mut command = Command::new(launcher);
        match self {
            Self::Ssh(target) => {
                command.arg("-T");
                if let Some(port) = target.port {
                    command.args(["-p", &port.to_string()]);
                }
                if let Some(file) = &target.identity_file {
                    command.arg("-i").arg(file);
                }
                if let Some(jump) = &target.jump {
                    command.args(["-J", jump]);
                }
                let mut remote = String::from("exec");
                for argument in std::iter::once(executable).chain(args.iter().copied()) {
                    remote.push_str(" '");
                    remote.push_str(&argument.replace('\'', "'\\''"));
                    remote.push('\'');
                }
                command.args(["--", &target.destination, &remote]);
            }
            Self::Wsl { distribution } => {
                command
                    .args(["--distribution", distribution, "--exec", executable])
                    .args(args);
            }
        }
        Ok(command)
    }
}

impl SshTarget {
    fn validate(&self) -> io::Result<()> {
        if !valid_destination(&self.destination)
            || self
                .jump
                .as_ref()
                .is_some_and(|jump| !jump.split(',').all(valid_destination))
            || self.identity_file.as_ref().is_some_and(|file| {
                let bytes = file.as_os_str().as_encoded_bytes();
                bytes.is_empty() || bytes[0] == b'-' || bytes.iter().any(u8::is_ascii_control)
            })
        {
            return Err(invalid("invalid SSH target"));
        }
        Ok(())
    }
}

fn valid_destination(value: &str) -> bool {
    valid_host(value)
        && value
            .split_once('@')
            .is_none_or(|(user, host)| valid_host(user) && valid_host(host) && !host.contains('@'))
}

fn valid_distribution(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && !name.contains(char::is_control)
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.%+@[]:-".contains(&byte))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
