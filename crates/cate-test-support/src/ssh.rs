use std::{
    fs,
    num::NonZeroU16,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{net::TcpStream, process::Child, time::Instant};

pub struct PrivateSsh {
    pub daemon: Child,
    pub destination: String,
    pub port: NonZeroU16,
    pub identity_file: PathBuf,
    pub launcher: PathBuf,
}

/// The host the fixture's own SSH config names.
pub const PRIVATE_SSH_ALIAS: &str = "cate-fixture";

impl PrivateSsh {
    /// A launcher like the person's own `ssh`: it reads an SSH config (the
    /// fixture's `h/.ssh/config`, never the user's), prompts through
    /// `SSH_ASKPASS` and obeys the caller's options. [`Self::launcher`] is
    /// the stricter one that asks nothing.
    pub fn configured_launcher(&self) -> PathBuf {
        let root = self.launcher.parent().unwrap();
        let directory = root.join("h/.ssh");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let (user, host) = self.destination.split_once('@').unwrap();
        // OpenSSH finds `~/.ssh` through the account, not HOME, so every
        // default under it is named here.
        fs::write(
            directory.join("config"),
            format!(
                "\
Host {PRIVATE_SSH_ALIAS}
  HostName {host}
  Port {port}
  User {user}

Host *
  IdentityFile {identity}
  IdentitiesOnly yes
  IdentityAgent none
  AddKeysToAgent no
  UserKnownHostsFile {root}/known_hosts
  GlobalKnownHostsFile /dev/null
",
                port = self.port,
                identity = self.identity_file.display(),
                root = root.display(),
            ),
        )
        .unwrap();
        let launcher = root.join("ssh-configured");
        fs::write(
            &launcher,
            concat!(
                "#!/bin/sh\n",
                "base=\"${0%/*}\"\n",
                "export HOME=\"$base/h\" ZDOTDIR=\"$base/h\" PATH=/usr/bin:/bin\n",
                "unset SSH_AUTH_SOCK\n",
                "exec /usr/bin/ssh -F \"$base/h/.ssh/config\" \"$@\"\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        launcher
    }
}

/// Starts a disposable loopback OpenSSH daemon with generated host and client keys.
pub async fn private_ssh(root: &Path) -> PrivateSsh {
    let user = Command::new("/usr/bin/id")
        .env_clear()
        .arg("-un")
        .output()
        .unwrap();
    assert!(user.status.success());
    let user = std::str::from_utf8(&user.stdout).unwrap().trim();
    assert!(
        user.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    );

    // Leave room for the workspace socket under Darwin's sockaddr_un limit.
    let home = root.join("h");
    fs::create_dir(&home).unwrap();
    for key in ["host", "client"] {
        assert!(
            Command::new("/usr/bin/ssh-keygen")
                .env_clear()
                .env("HOME", &home)
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(root.join(key))
                .status()
                .unwrap()
                .success()
        );
    }

    let reservation = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = reservation.local_addr().unwrap();
    let host = fs::read_to_string(root.join("host.pub")).unwrap();
    let mut public_key = host.split_ascii_whitespace();
    fs::write(
        root.join("known_hosts"),
        format!(
            "[127.0.0.1]:{} {} {}\n",
            address.port(),
            public_key.next().unwrap(),
            public_key.next().unwrap(),
        ),
    )
    .unwrap();
    let config = root.join("sshd.conf");
    fs::write(
        &config,
        format!(
            "\
Port {port}
ListenAddress 127.0.0.1
HostKey {root}/host
AuthorizedKeysFile {root}/client.pub
PidFile {root}/sshd.pid
AllowUsers {user}
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
PermitTTY no
PermitUserEnvironment no
PermitUserRC no
DisableForwarding yes
PrintMotd no
SetEnv HOME={root}/h ZDOTDIR={root}/h
",
            port = address.port(),
            root = root.display(),
        ),
    )
    .unwrap();
    let launcher = root.join("ssh-launcher");
    fs::write(
        &launcher,
        concat!(
            "#!/bin/sh\n",
            "base=\"${0%/*}\"\n",
            "exec /usr/bin/env -i PATH=/usr/bin:/bin HOME=\"$base/h\" ",
            "ZDOTDIR=\"$base/h\" /usr/bin/ssh -F /dev/null -o BatchMode=yes ",
            "-o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=/dev/null ",
            "-o UserKnownHostsFile=\"$base/known_hosts\" -o IdentityAgent=none ",
            "-o IdentitiesOnly=yes -o ControlMaster=no -o ConnectTimeout=2 \"$@\"\n",
        ),
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();

    let log = root.join("sshd.log");
    let mut daemon = tokio::process::Command::new("/usr/sbin/sshd");
    daemon
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("ZDOTDIR", &home)
        .args(["-D", "-e", "-f"])
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(&log).unwrap())
        .kill_on_drop(true);
    drop(reservation);
    let mut daemon = daemon.spawn().unwrap();
    let ready_by = Instant::now() + Duration::from_secs(3);
    while TcpStream::connect(address).await.is_err() {
        assert!(
            daemon.try_wait().unwrap().is_none() && Instant::now() < ready_by,
            "private sshd did not start: {}",
            fs::read_to_string(&log).unwrap(),
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    PrivateSsh {
        daemon,
        destination: format!("{user}@127.0.0.1"),
        port: NonZeroU16::new(address.port()).unwrap(),
        identity_file: root.join("client"),
        launcher,
    }
}
