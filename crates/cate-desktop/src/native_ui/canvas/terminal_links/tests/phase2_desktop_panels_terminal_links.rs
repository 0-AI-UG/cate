use super::{FileLink, LinkPress, OpenLink, link_fixture, web_url};
use gpui_kit::{ClickEvent, Modifiers};

#[test]
fn terminal_links_use_the_mac_platform_modifier_and_shift_selects_the_system_browser() {
    let (panel, frame, grid, click) = link_fixture();
    let open = |modifiers| {
        let mut click = click.clone();
        click.down.modifiers = modifiers;
        click.up.modifiers = modifiers;
        LinkPress::capture(&panel, &frame, grid, &click.down)?.release(
            &panel,
            &frame,
            grid,
            &ClickEvent::Mouse(click),
        )
    };

    for rejected in [
        Modifiers::default(),
        Modifiers {
            control: true,
            ..Default::default()
        },
        Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        },
    ] {
        assert_eq!(open(rejected), None);
    }

    for shift in [false, true] {
        let accepted = Modifiers {
            platform: true,
            shift,
            ..Default::default()
        };
        assert_eq!(
            open(accepted),
            Some(OpenLink::Web {
                url: web_url("https://first.invalid/").unwrap(),
                external: shift,
            })
        );
    }
}

fn open_osc8(uri: &str) -> Option<OpenLink> {
    let (panel, mut frame, grid, click) = link_fixture();
    frame.metadata.links[0].uri = uri.into();
    LinkPress::capture(&panel, &frame, grid, &click.down)?.release(
        &panel,
        &frame,
        grid,
        &ClickEvent::Mouse(click),
    )
}

#[test]
fn osc8_activation_preserves_a_web_destination_and_exact_workspace_file_positions() {
    assert_eq!(
        open_osc8("https://example.com/x"),
        Some(OpenLink::Web {
            url: web_url("https://example.com/x").unwrap(),
            external: false,
        })
    );
    for (uri, path, line, column) in [
        ("file:///repo/a%20b.ts", "/repo/a b.ts", None, None),
        ("file:///repo/a.ts:12:5", "/repo/a.ts", Some(12), Some(5)),
        ("file:///repo/a.ts#L7", "/repo/a.ts", Some(7), None),
    ] {
        assert_eq!(
            open_osc8(uri),
            Some(OpenLink::File(FileLink {
                path: path.into(),
                line,
                column,
            })),
            "{uri}"
        );
    }
    assert_eq!(open_osc8("file://remote.invalid/repo/a.ts:12:5"), None);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "gap: terminal-osc8-windows-drive-is-rewritten-as-unix-path"]
fn osc8_activation_preserves_the_remote_windows_drive_on_a_mac_client() {
    assert_eq!(
        open_osc8("file:///C:/work/a.ts"),
        Some(OpenLink::File(FileLink {
            path: "C:/work/a.ts".into(),
            line: None,
            column: None,
        })),
        "the client must retain the other workspace's path spelling"
    );
}
