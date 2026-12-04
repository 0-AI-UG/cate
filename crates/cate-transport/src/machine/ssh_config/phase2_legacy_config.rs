use super::*;

#[test]
fn legacy_config_keeps_first_hints_for_concrete_aliases_and_lists_includes_in_order() {
    let (hosts, includes) = parse(
        r#"Include ~/.orbstack/ssh/config config.d/*
# a comment
Host prod staging
  HostName 10.0.0.5
  User deploy # trailing comment
  Port 2222
Host *.internal !bad *
  User nobody
Match host prod
  User other
Host prod
  User ignored
Host=box
  HostName="box.example.com"
Host -oProxyCommand=x"#,
    );
    let deployment = |alias: &str| SshConfigHost {
        alias: alias.into(),
        hostname: Some("10.0.0.5".into()),
        user: Some("deploy".into()),
        port: NonZeroU16::new(2222),
    };
    assert_eq!(
        hosts,
        [
            deployment("prod"),
            deployment("staging"),
            SshConfigHost {
                alias: "box".into(),
                hostname: Some("box.example.com".into()),
                user: None,
                port: None,
            }
        ]
    );
    assert_eq!(includes, ["~/.orbstack/ssh/config", "config.d/*"]);
}

#[test]
fn windows_text_keeps_quoted_drive_paths_and_ignores_bom_and_crlf() {
    let (hosts, includes) = parse(concat!(
        "\u{feff}Include \"C:\\Users\\My Name\\.ssh\\work\" C:/ssh/extra\r\n",
        "Host win\r\n",
        "  HostName 10.0.0.9\r\n",
        "  User Administrator\r\n",
    ));
    assert_eq!(
        hosts,
        [SshConfigHost {
            alias: "win".into(),
            hostname: Some("10.0.0.9".into()),
            user: Some("Administrator".into()),
            port: None,
        }]
    );
    assert_eq!(includes, [r"C:\Users\My Name\.ssh\work", "C:/ssh/extra"]);
}

#[test]
fn legacy_windows_wildcard_and_home_includes_keep_both_original_paths() {
    let (hosts, includes) = parse("Include conf.d\\*.conf ~\\.ssh\\extra\r\n");
    assert!(hosts.is_empty());
    assert_eq!(includes, [r"conf.d\*.conf", r"~\.ssh\extra"]);
}

#[test]
fn native_include_discovery_follows_relative_wildcard_and_home_paths() {
    let run = cate_test_support::TestRun::new().unwrap();
    let ssh = run.root().join(".ssh");
    fs::create_dir_all(ssh.join("conf.d")).unwrap();
    let directive = if cfg!(windows) {
        "Include conf.d\\*.conf ~\\.ssh\\extra\r\n"
    } else {
        "Include conf.d/*.conf ~/.ssh/extra\r\n"
    };
    fs::write(ssh.join("config"), directive).unwrap();
    fs::write(ssh.join("conf.d/a.conf"), "Host a\r\n").unwrap();
    fs::write(ssh.join("extra"), "Host b\r\n").unwrap();
    let aliases: Vec<_> = list_ssh_hosts(run.root())
        .unwrap()
        .into_iter()
        .map(|host| host.alias)
        .collect();
    assert_eq!(aliases, ["a", "b"]);
}
