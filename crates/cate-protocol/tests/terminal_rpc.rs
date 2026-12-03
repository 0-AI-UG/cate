use cate_model::EpochId;
use cate_protocol::{
    MethodScope, RpcMethod, terminal_rpc as rpc,
    terminal_screen::{Cursor, Size},
};
#[test]
fn terminal_contracts_bound_native_actions_receipts_and_discovery() {
    let epoch = EpochId::new("epoch").unwrap();
    let mut command = rpc::TerminalCommand {
        epoch: epoch.clone(),
        sequence: 1,
        terminal: 1,
        action: rpc::TerminalAction::Input {
            bytes: vec![255; rpc::MAX_INPUT_BYTES],
        },
    };
    assert!(command.valid());
    assert!(
        serde_json::to_vec(&rpc::Control::request(1, &command).unwrap())
            .unwrap()
            .len()
            < cate_protocol::MAX_CONTROL_BYTES
    );
    let mut ack = rpc::TerminalAck {
        epoch: epoch.clone(),
        sequence: 1,
        terminal: 1,
        outcome: rpc::TerminalOutcome::Input {
            accepted: rpc::MAX_INPUT_BYTES as u32,
        },
    };
    assert!(ack.matches(&command));
    for accepted in [0, 7] {
        ack.outcome = rpc::TerminalOutcome::Input { accepted };
        assert!(ack.matches(&command));
    }
    ack.outcome = rpc::TerminalOutcome::Input {
        accepted: rpc::MAX_INPUT_BYTES as u32 + 1,
    };
    assert!(!ack.matches(&command));
    command.action = rpc::TerminalAction::Input { bytes: vec![] };
    assert!(!command.valid());
    command.action = rpc::TerminalAction::Input {
        bytes: vec![0; rpc::MAX_INPUT_BYTES + 1],
    };
    assert!(!command.valid());
    let size = Size {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    };
    command.action = rpc::TerminalAction::Resize { size };
    assert!(command.valid());
    ack.outcome = rpc::TerminalOutcome::Resized;
    assert!(ack.matches(&command));
    ack.outcome = rpc::TerminalOutcome::Rejected {
        reason: rpc::TerminalRejection::Untrusted,
    };
    assert!(ack.matches(&command));
    command.sequence = 0;
    assert!(!command.valid());
    command.sequence = 1;
    command.terminal = 0;
    assert!(!command.valid());
    command.terminal = 1;
    command.action = rpc::TerminalAction::Resize {
        size: Size {
            rows: 256,
            cols: 512,
            ..size
        },
    };
    assert!(!command.valid());
    assert!(rpc::Control::decode_params(serde_json::json!({"epoch":"epoch","sequence":1,"terminal":1,"action":{"kind":"input","bytes":[65],"extra":true}})).is_err());
    let info = rpc::TerminalInfo {
        cursor: Cursor {
            viewport: 0,
            epoch: epoch.clone(),
            terminal: 1,
            revision: 0,
        },
        size,
        blocked: false,
        exit: None,
        foreground: None,
        clipboard: None,
        ports: Vec::new(),
    };
    let mut catalog = rpc::TerminalCatalog {
        epoch,
        terminals: vec![info.clone()],
    };
    assert!(catalog.valid());
    for (name, valid) in [
        (None, true),
        (Some("vim"), true),
        (Some(""), false),
        (Some("a\u{7}b"), false),
        (Some(&*"x".repeat(rpc::MAX_PROGRAM_NAME_BYTES + 1)), false),
    ] {
        catalog.terminals[0].foreground = Some(rpc::ForegroundProgram {
            name: name.map(str::to_owned),
        });
        assert_eq!(catalog.valid(), valid, "{name:?}");
    }
    catalog.terminals[0].exit = Some(cate_protocol::screen_rpc::ScreenExit {
        code: Some(0),
        signal: None,
    });
    assert!(!catalog.valid(), "an exited terminal runs no program");
    catalog.terminals[0].exit = None;
    catalog.terminals[0].foreground = None;
    for (sequence, text, valid) in [
        (1, "copied".to_owned(), true),
        (0, "copied".to_owned(), false),
        (2, String::new(), false),
        (3, "x".repeat(rpc::MAX_CLIPBOARD_BYTES + 1), false),
    ] {
        catalog.terminals[0].clipboard = Some(rpc::TerminalClipboard { sequence, text });
        assert_eq!(catalog.valid(), valid, "{sequence}");
    }
    catalog.terminals[0].clipboard = None;
    for (ports, valid) in [
        (vec![3000, 5173], true),
        (vec![5173, 3000], false),
        (vec![3000, 3000], false),
        (vec![0, 3000], false),
        ((1..=rpc::MAX_TERMINAL_PORTS as u16).collect(), true),
        ((1..=rpc::MAX_TERMINAL_PORTS as u16 + 1).collect(), false),
    ] {
        catalog.terminals[0].ports = ports;
        assert_eq!(catalog.valid(), valid, "{:?}", catalog.terminals[0].ports);
    }
    catalog.terminals[0].ports = vec![3000];
    catalog.terminals[0].exit = Some(cate_protocol::screen_rpc::ScreenExit {
        code: Some(0),
        signal: None,
    });
    assert!(!catalog.valid(), "an exited terminal listens on no port");
    catalog.terminals[0].exit = None;
    let listed = serde_json::to_value(&catalog.terminals[0]).unwrap();
    assert_eq!(listed["ports"], serde_json::json!([3000]));
    catalog.terminals[0].ports = Vec::new();
    let quiet = serde_json::to_value(&catalog.terminals[0]).unwrap();
    assert!(quiet.get("ports").is_none(), "no ports are omitted");
    // Older peers omit the field.
    let decoded: rpc::TerminalInfo = serde_json::from_value({
        let mut value = serde_json::to_value(&info).unwrap();
        value.as_object_mut().unwrap().remove("foreground");
        value.as_object_mut().unwrap().remove("clipboard");
        value
    })
    .unwrap();
    assert_eq!(decoded, info);
    catalog.terminals.push(info.clone());
    assert!(!catalog.valid());
    catalog.terminals = (1..=rpc::MAX_TERMINALS as u64)
        .map(|terminal| rpc::TerminalInfo {
            cursor: Cursor {
                terminal,
                ..info.cursor.clone()
            },
            ..info.clone()
        })
        .collect();
    assert!(catalog.valid());
    catalog.terminals.push(rpc::TerminalInfo {
        cursor: Cursor {
            terminal: 9,
            ..info.cursor
        },
        ..info
    });
    assert!(!catalog.valid());
    for method in rpc::METHODS {
        assert_eq!(method.scope, MethodScope::Workspace);
        assert!(cate_protocol::workspace_rpc::METHODS.contains(method));
    }
}
