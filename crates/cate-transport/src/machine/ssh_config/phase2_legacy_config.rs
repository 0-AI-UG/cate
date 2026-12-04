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
