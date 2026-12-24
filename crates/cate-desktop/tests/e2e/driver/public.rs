//! Public websites in a Browser, drawn by the real page host. The names and
//! addresses are public, the sites are listeners on this machine.

mod web;

use super::{App, artifact};
use serde_json::json;
use std::fs;
use web::{Answer, Request, Web};

/// The app on a network with one site behind these names.
struct Public {
    app: App,
    web: Web,
    heard: Vec<String>,
}

impl Drop for Public {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.heard.extend(self.web.heard());
            eprintln!("the site also heard {:?}", self.heard);
        }
    }
}

impl Public {
    /// Opens a Browser whose names lead to `site`, each at its own address.
    fn open(
        name: &'static str,
        names: &[&str],
        site: impl Fn(&Request) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let web = Web::serve(site);
        let mut network = json!({ "names": {}, "listeners": {} });
        for (at, name) in names.iter().enumerate() {
            let address = format!("93.184.216.{}", at + 1);
            network["listeners"][format!("{address}:80")] =
                format!("127.0.0.1:{}", web.port()).into();
            network["names"][*name] = json!([address]);
        }
        let mut app = App::launch_program(
            artifact("CATE_E2E_PAGE_APP"),
            name,
            &[],
            None,
            &[],
            true,
            |root, _| fs::write(root.join("network.json"), network.to_string()).unwrap(),
        );
        app.wait_workspace();
        app.click("AXButton", "Browser");
        app.wait_for("the address field to have the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused)
        });
        Self {
            app,
            web,
            heard: Vec::new(),
        }
    }

    /// Enters this address in the focused address field.
    fn go_to(&mut self, url: &str) {
        self.app.key("cmd-a");
        self.app.text(url);
        self.app.key("enter");
    }

    /// Waits until the site was asked for, or told, a line starting like this.
    fn hear(&mut self, line: &str) -> String {
        let (web, heard) = (&self.web, &mut self.heard);
        self.app
            .wait_for(&format!("the site to hear {line:?}"), |_| {
                heard.extend(web.heard());
                let at = heard.iter().position(|said| said.starts_with(line))?;
                Some(heard.remove(at))
            })
    }
}

#[test]
fn a_public_site_loads_with_its_redirects_other_hosts_and_web_sockets() {
    let mut public = Public::open(
        "public-site",
        &["news.example", "www.news.example", "cdn.news.example"],
        |request| match (request.host.as_str(), request.path.as_str()) {
            ("news.example", "/") => Answer::Full(
                "301 Moved Permanently",
                "Location: http://www.news.example/front\r\n".into(),
                Vec::new(),
            ),
            ("www.news.example", "/front") => Answer::Page(
                "<title>Public news</title><body><script>
                const picture = new Image();
                picture.onload = () => say('picture ' + picture.width);
                picture.onerror = () => say('no picture');
                picture.src = 'http://cdn.news.example/picture.svg';
                const socket = new WebSocket('ws://www.news.example/live');
                socket.onopen = () => socket.send('hello');
                socket.onmessage = event => say('socket ' + event.data);
                fetch('http://missing.example/').catch(() => say('missing'));
                </script>"
                    .into(),
            ),
            ("cdn.news.example", "/picture.svg") => Answer::Full(
                "200 OK",
                "Content-Type: image/svg+xml\r\n".into(),
                b"<svg xmlns='http://www.w3.org/2000/svg' width='7' height='5'/>".to_vec(),
            ),
            ("www.news.example", "/live") => Answer::Echo,
            _ => Answer::Full("404 Not Found", String::new(), Vec::new()),
        },
    );
    public.go_to("http://news.example/");
    public.hear("picture 7");
    public.hear("socket hello");
    public.hear("missing");
    public.app.wait_element("AXButton", "Public news");
}
