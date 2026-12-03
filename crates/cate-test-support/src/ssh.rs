use std::{
    fs,
    num::NonZeroU16,
    os::unix::fs::PermissionsExt,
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
