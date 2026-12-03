use cate_test_support::TestRun;
use cate_transport::machine::list_ssh_hosts;
use std::{fs, io, path::Path};

#[test]
fn ssh_discovery_lists_concrete_aliases_in_order_and_follows_includes_once() {
    let fixture = TestRun::new().unwrap();
    let ssh = fixture.root().join(".ssh");
    fs::create_dir_all(ssh.join("config.d")).unwrap();
    fs::create_dir(fixture.root().join(".extra")).unwrap();
    let marker = fixture.root().join("unexpected-match-exec");
    fs::write(
        ssh.join("config"),
        format!(
            "Include config.d/?.conf ~/.extra/ssh config\n\
             Host prod *.example !excluded user@wrong\n  User deploy\n  Port 2222\n\
             Host prod\n User other\n Port 2223\n\
             Match exec \"touch {}\"\n  Include hidden.conf\n  User injected\n",
            marker.display()
        ),
    )
    .unwrap();
    fs::write(
        ssh.join("config.d/b.conf"),
        "Host beta prod\n User include\n",
    )
    .unwrap();
    fs::write(ssh.join("config.d/a.conf"), "Host alpha\n User admin\n").unwrap();
    fs::write(ssh.join(".extra-fake"), "Host unused\n").unwrap();
    fs::write(ssh.join("hidden.conf"), "Host hidden\n").unwrap();
    fs::write(
        fixture.root().join(".extra/ssh"),
        "Host orb\n HostName 127.0.0.1\n Port 32222",
    )
    .unwrap();
    let hosts = list_ssh_hosts(fixture.root()).unwrap();
    assert_eq!(
        hosts
            .iter()
            .map(|host| host.alias.as_str())
            .collect::<Vec<_>>(),
        ["prod", "alpha", "beta", "orb"]
    );
    assert_eq!(hosts[0].user.as_deref(), Some("deploy"));
    assert_eq!(hosts[0].port.unwrap().get(), 2222);
    assert_eq!(hosts[3].hostname.as_deref(), Some("127.0.0.1"));
    assert_eq!(hosts[3].port.unwrap().get(), 32222);
    assert!(!marker.exists());
    let command = hosts[0]
        .target()
        .command(Path::new("ssh"), "/opt/cate", &["bridge"])
        .unwrap();
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["-T", "--", "prod", "exec '/opt/cate' 'bridge'"]
    );
}

#[test]
fn ssh_discovery_reads_quoted_absolute_includes_bom_and_crlf() {
    let fixture = TestRun::new().unwrap();
    let ssh = fixture.root().join(".ssh");
    let outside = fixture.root().join("My # Folder");
    fs::create_dir(&ssh).unwrap();
    fs::create_dir(&outside).unwrap();
    let include = outside.join("hosts.conf");
    fs::write(&include, "Host spaced\r\n User admin\r\n").unwrap();
    fs::write(
        ssh.join("config"),
        format!(
            "\u{feff}Include \"{}\" # comment\r\nHost=main\r\n  Port = 2200\r\n",
            include.display()
        ),
    )
    .unwrap();
    let hosts = list_ssh_hosts(fixture.root()).unwrap();
    assert_eq!(hosts[0].alias, "main");
    assert_eq!(hosts[0].port.unwrap().get(), 2200);
    assert_eq!(hosts[1].alias, "spaced");
    assert_eq!(hosts[1].user.as_deref(), Some("admin"));
    assert!(
        list_ssh_hosts(&fixture.root().join("missing"))
            .unwrap()
            .is_empty()
    );
    fs::write(ssh.join("config"), vec![b'x'; 256 * 1024 + 1]).unwrap();
    assert_eq!(
        list_ssh_hosts(fixture.root()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[cfg(windows)]
#[test]
fn ssh_discovery_follows_windows_home_includes() {
    let fixture = TestRun::new().unwrap();
    let ssh = fixture.root().join(".ssh");
    fs::create_dir_all(ssh.join("conf.d")).unwrap();
    fs::write(ssh.join("config"), r"Include conf.d\*.conf ~\.ssh\extra").unwrap();
    fs::write(ssh.join("conf.d").join("a.conf"), "Host a").unwrap();
    fs::write(ssh.join("extra"), "Host b").unwrap();
    assert_eq!(
        list_ssh_hosts(fixture.root())
            .unwrap()
            .into_iter()
            .map(|host| host.alias)
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
}

#[cfg(unix)]
#[test]
fn wsl_discovery_runs_quiet_listing_and_decodes_native_output() {
    use cate_transport::machine::{MachineTarget, list_wsl_distributions};
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use tokio::time::Instant;

    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let fixture = TestRun::new().unwrap();
        let launcher = fixture.root().join("wsl fixture");
        let output = fixture.root().join("wsl fixture.out");
        let deadline = || Instant::now() + Duration::from_secs(3);
        fs::write(&launcher, "#!/bin/sh\n[ \"$#\" -eq 2 ] && [ \"$1\" = --list ] && [ \"$2\" = --quiet ] || exit 2\nexec /bin/cat \"$0.out\"\n").unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let list = "Ubuntu\r\nDebian Test\r\n東京\r\nUbuntu\r\n";
        let utf16: Vec<_> = list.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let with_bom: Vec<_> = [0xff, 0xfe].into_iter().chain(utf16.iter().copied()).collect();
        for bytes in [list.as_bytes(), &utf16, &with_bom] {
            fs::write(&output, bytes).unwrap();
            let discovered = list_wsl_distributions(&launcher, deadline()).await.unwrap();
            assert_eq!(discovered, ["Ubuntu", "Debian Test", "東京"].map(|name| MachineTarget::Wsl { distribution: name.into() }));
            let command = discovered[1].command(&launcher, "/opt/cate", &["bridge"]).unwrap();
            assert_eq!(command.get_args().collect::<Vec<_>>(), ["--distribution", "Debian Test", "--exec", "/opt/cate", "bridge"]);
        }
        fs::write(&output, b"--invalid\n").unwrap();
        assert_eq!(list_wsl_distributions(&launcher, deadline()).await.unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::write(&output, vec![b'x'; 64 * 1024 + 1]).unwrap();
        assert_eq!(list_wsl_distributions(&launcher, deadline()).await.unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::write(&launcher, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
        assert_eq!(
            list_wsl_distributions(&launcher, Instant::now() + Duration::from_millis(100)).await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    });
}
