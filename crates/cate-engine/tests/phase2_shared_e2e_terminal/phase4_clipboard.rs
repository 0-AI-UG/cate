use super::{SharedTerminal, await_terminal, raw_input, retire_screen, wait_screen};
use cate_protocol::terminal_rpc::TerminalClipboard;

#[tokio::test]
async fn osc52_offers_follow_the_pty_when_one_desktop_retires_its_screen() {
    let mut fixture = SharedTerminal::start().await;
    let terminal = fixture.terminal;
    let (a_screen, b_screen) = (fixture.a_screen, fixture.b_screen);
    assert_eq!(fixture.screen_feeds.usage().viewers, 2);
    let initial = await_terminal(&mut fixture.a, terminal, |_| true).await;
    assert_eq!(initial.clipboard, None);

    raw_input(
        &mut fixture.a,
        terminal,
        b"printf '\\033]52;c;ZnJvbSB0bXV4\\007'; echo CLIPBOARD-'OFFER-ONE'\r",
    )
    .await;
    wait_screen(&mut fixture.a, a_screen, "CLIPBOARD-OFFER-ONE").await;
    let first = TerminalClipboard {
        sequence: 1,
        text: "from tmux".into(),
    };
    for client in [&mut fixture.a, &mut fixture.b] {
        let offer = await_terminal(client, terminal, |entry| entry.clipboard.is_some()).await;
        assert_eq!(offer.clipboard.as_ref(), Some(&first));
    }

    retire_screen(&mut fixture.a, a_screen).await;
    // The runtime counts the viewer until a request still under way ends.
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while fixture.screen_feeds.usage().viewers != 1 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the retired screen feed was not released");
    raw_input(
        &mut fixture.b,
        terminal,
        b"printf '\\033]52;;c3RpbGwgdmlzaWJsZQ==\\007'; echo CLIPBOARD-'OFFER-TWO'\r",
    )
    .await;
    wait_screen(&mut fixture.b, b_screen, "CLIPBOARD-OFFER-TWO").await;
    let offer = await_terminal(&mut fixture.b, terminal, |entry| {
        entry
            .clipboard
            .as_ref()
            .is_some_and(|offer| offer.sequence > first.sequence)
    })
    .await;
    assert_eq!(
        offer.clipboard,
        Some(TerminalClipboard {
            sequence: 2,
            text: "still visible".into(),
        })
    );
    assert!(fixture.a.session().screens().state(a_screen).is_none());
    assert!(fixture.b.session().screens().frame(b_screen).is_some());
    fixture.finish().await;
}
