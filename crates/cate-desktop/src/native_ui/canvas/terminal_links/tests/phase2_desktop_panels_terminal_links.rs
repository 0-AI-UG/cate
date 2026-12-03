use super::{LinkPress, OpenLink, link_fixture, web_url};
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
