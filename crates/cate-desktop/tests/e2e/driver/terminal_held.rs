//! A terminal that another screen holds: covered, deaf, and taken back.

use super::{
    App, as_client_of,
    terminal_fit::{SIZES, settled},
};
use cate_protocol::terminal_screen::Size;
use std::{fs, path::Path, thread};
use tokio::sync::oneshot;

/// Takes the workspace's terminal at 10 rows of 30, and holds it until told.
fn take_elsewhere(root: &Path) -> (oneshot::Sender<()>, thread::JoinHandle<()>) {
    let root = root.to_path_buf();
    let (leave, mut left) = oneshot::channel();
    let holder = thread::spawn(move || {
        as_client_of(&root, async |client| {
            client.refresh_terminal_sessions().unwrap();
            client.refresh_terminals().unwrap();
            let terminal = loop {
                let found = client
                    .session()
                    .terminal_sessions()
                    .last_catalog()
                    .and_then(|(catalog, _)| catalog.sessions.iter().find_map(|s| s.terminal));
                match found {
                    Some(terminal) if client.session().terminals().catalog().is_some() => {
                        break terminal;
                    }
                    _ => client.step().await.unwrap(),
                };
            };
            let view = client.open_screen(terminal).unwrap();
            while client.session().screens().frame(view).is_none() {
                client.step().await.unwrap();
            }
            client.want_screen(
                view,
                Size {
                    rows: 10,
                    cols: 30,
                    pixel_width: 0,
                    pixel_height: 0,
                },
            );
            client.take_screen(view).unwrap();
            loop {
                tokio::select! {
                    _ = &mut left => break,
                    step = client.step() => { step.unwrap(); }
                }
            }
        });
    });
    (leave, holder)
}

#[test]
fn a_terminal_another_device_holds_is_covered_until_taken_back_or_left() {
    // The program also keeps what is typed into it.
    let script = format!("exec 3<&0; /bin/cat <&3 >> \"$HOME/typed\" & {SIZES}");
    let mut app = App::start("terminal-held", &[], Some(&script));
    let typed = app.fixture.root().join("home/typed");
    app.click("AXButton", "Terminal");
    app.wait_element("AXButton", "Focus terminal");
    let fitted = settled(&mut app, 2);
    app.click("AXButton", "Focus terminal");

    let (leave, holder) = take_elsewhere(app.fixture.root());
    assert_eq!(settled(&mut app, 3)[2], (10, 30));
    app.wait_element("AXGroup", "In use on Another device");
    app.wait_element("AXButton", "Use here");
    app.text("unheard");
    app.key("enter");

    app.click("AXButton", "Use here");
    app.wait_gone("AXButton", "Use here");
    assert_eq!(settled(&mut app, 4)[3], fitted[1]);
    app.text("heard");
    app.key("enter");
    app.wait_for("the program to read the line", |_| {
        fs::read_to_string(&typed)
            .ok()
            .filter(|text| !text.is_empty())
    });
    assert_eq!(fs::read_to_string(&typed).unwrap(), "heard\n");
    leave.send(()).unwrap();
    holder.join().unwrap();

    // A holder that leaves gives the terminal back by itself.
    let (leave, holder) = take_elsewhere(app.fixture.root());
    assert_eq!(settled(&mut app, 5)[4], (10, 30));
    app.wait_element("AXButton", "Use here");
    leave.send(()).unwrap();
    holder.join().unwrap();
    app.wait_gone("AXButton", "Use here");
    assert_eq!(settled(&mut app, 6)[5], fitted[1]);
}
