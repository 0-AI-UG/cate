use cate_transport::machine::{MachineTarget, SshTarget};
use std::{num::NonZeroU16, path::Path};

#[test]
fn ssh_input_connects_by_alias_or_by_validated_command_fields() {
    let direct: SshTarget = "user@example.com".parse().unwrap();
    assert_eq!(direct.destination, "user@example.com");
    assert!(direct.port.is_none() && direct.identity_file.is_none() && direct.jump.is_none());
    let input =
        r#"ssh -p2222 -i "~/.ssh/my key" -J bastion,alice@other:22 -l operator -- [fe80::1%en0]"#;
    let target: SshTarget = input.parse().unwrap();
    assert_eq!(target.destination, "operator@[fe80::1%en0]");
    let command = MachineTarget::Ssh(target)
        .command(Path::new("ssh"), "/opt/cate engine", &["bridge"])
        .unwrap();
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "-T",
            "-p",
            "2222",
            "-i",
            "~/.ssh/my key",
            "-J",
            "bastion,alice@other:22",
            "--",
            "operator@[fe80::1%en0]",
            "exec '/opt/cate engine' 'bridge'"
        ],
    );
    let embedded: SshTarget = "ssh -l operator supplied@box".parse().unwrap();
    assert_eq!(embedded.destination, "supplied@box");
    let login: SshTarget = "ssh -p2222 -l operator box".parse().unwrap();
    assert_eq!(login.destination, "operator@box");
    assert_eq!(login.port, NonZeroU16::new(2222));
}

#[test]
fn ssh_input_refuses_unsupported_options_extra_words_and_invalid_values() {
    for input in [
        "",
        "ssh",
        "ssh 'unclosed",
        "ssh -o ProxyCommand=unexpected box",
        "ssh box uptime",
        "ssh -p 0 box",
        "ssh -p 65536 box",
        "ssh -p +22 box",
        "ssh -l '' box",
        "ssh -l u@other box",
        "ssh -i '' box",
        "ssh -i -x box",
        "ssh -J one,-x box",
        "ssh -J @box host",
        "ssh -- -oProxyCommand=unexpected",
        "ssh -l operator -- -x",
        "ssh user@",
        "ssh @box",
        "ssh u@other@box",
        "ssh box # uptime",
        "ssh -p",
        "ssh -i 'bad\nkey' box",
    ] {
        assert!(input.parse::<SshTarget>().is_err(), "{input:?}");
    }
    let unsupported = "ssh -v box".parse::<SshTarget>().unwrap_err();
    assert!(unsupported.to_string().contains("use an SSH config alias"));
}

#[test]
fn ssh_input_round_trips_literal_identity_paths_for_the_picker() {
    let quoted = "ssh -p 22 -i '/k e y' u@h";
    let target: SshTarget = quoted.parse().unwrap();
    assert_eq!(target.identity_file.as_deref(), Some(Path::new("/k e y")));
    assert_eq!(target.format_command().unwrap(), quoted);

    for path in [
        "/k e y",
        "/tmp/key's \"name\" #1",
        r"C:\Users\someone\My Key",
        "~/.ssh/$(example)",
    ] {
        let target = SshTarget {
            destination: "u@box".into(),
            port: NonZeroU16::new(22),
            identity_file: Some(path.into()),
            jump: Some("first,second:23".into()),
        };
        let formatted = target.format_command().unwrap();
        assert_eq!(formatted.parse::<SshTarget>().unwrap(), target);
        let command = MachineTarget::Ssh(target)
            .command(Path::new("ssh"), "/opt/cate", &["bridge"])
            .unwrap();
        assert_eq!(command.get_args().nth(4).unwrap(), path);
    }
}

#[test]
fn ssh_builds_only_the_selected_options_and_one_remote_command() {
    let machine = MachineTarget::Ssh(SshTarget {
        destination: "alice@[fe80::1%en0]".into(),
        port: NonZeroU16::new(2222),
        identity_file: Some("/isolated/identity file".into()),
        jump: Some("first,alice@second:22".into()),
    });
    let command = machine
        .command(Path::new("ssh"), "/opt/cate engine", &["bridge"])
        .unwrap();
    assert_eq!(command.get_program(), "ssh");
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "-T",
            "-p",
            "2222",
            "-i",
            "/isolated/identity file",
            "-J",
            "first,alice@second:22",
            "--",
            "alice@[fe80::1%en0]",
            "exec '/opt/cate engine' 'bridge'"
        ]
    );
}

#[cfg(unix)]
#[test]
fn ssh_remote_arguments_round_trip_through_a_real_posix_shell() {
    let arguments = [
        "one space",
        "quoted'path",
        "$(printf bad); *",
        "line\nend",
        "",
    ];
    let mut args = vec!["<%s>\\n"];
    args.extend(arguments);
    let machine = MachineTarget::Ssh(SshTarget {
        destination: "fixture".into(),
        port: None,
        identity_file: None,
        jump: None,
    });
    let command = machine
        .command(Path::new("ssh"), "/usr/bin/printf", &args)
        .unwrap();
    let script = command.get_args().last().unwrap();
    let result = std::process::Command::new("/bin/sh")
        .env_clear()
        .arg("-c")
        .arg(script)
        .output()
        .unwrap();
    assert!(result.status.success());
    let expected: String = arguments
        .into_iter()
        .map(|argument| format!("<{argument}>\n"))
        .collect();
    assert_eq!(result.stdout, expected.as_bytes());
}

#[test]
fn wsl_uses_exec_arguments_without_shell_quoting() {
    let machine = MachineTarget::Wsl {
        distribution: "Debian Dev".into(),
    };
    let command = machine
        .command(
            Path::new("wsl.exe"),
            "/opt/cate engine",
            &["bridge", "/a'b; $(x)"],
        )
        .unwrap();
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "--distribution",
            "Debian Dev",
            "--exec",
            "/opt/cate engine",
            "bridge",
            "/a'b; $(x)"
        ]
    );
}

#[test]
fn targets_cannot_add_options_or_supply_invalid_arguments() {
    for (destination, jump) in [
        ("-oProxyCommand=x", None),
        ("host name", None),
        ("host", Some("yes,-x")),
        ("host", Some("x,")),
    ] {
        let machine = MachineTarget::Ssh(SshTarget {
            destination: destination.into(),
            port: None,
            identity_file: None,
            jump: jump.map(str::to_owned),
        });
        assert!(
            machine
                .command(Path::new("ssh"), "/cate", &["bridge"])
                .is_err()
        );
    }
    let machine = MachineTarget::Wsl {
        distribution: "--list".into(),
    };
    assert!(
        machine
            .command(Path::new("wsl.exe"), "/cate", &["bridge"])
            .is_err()
    );
    let machine = MachineTarget::Wsl {
        distribution: "Debian".into(),
    };
    assert!(
        machine
            .command(Path::new("wsl.exe"), "relative", &["bridge"])
            .is_err()
    );
    assert!(
        machine
            .command(Path::new("wsl.exe"), "/cate", &["x\0y"])
            .is_err()
    );
}
