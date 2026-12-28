//! Public websites in a Browser, drawn by the real page host. The names and
//! addresses are public, the sites are listeners on this machine.

mod certificates;
mod commands;
mod html_files;
mod web;

use super::{App, artifact};
use serde_json::json;
use std::{fs, io::Write, path::PathBuf, time::Instant};
use web::{Answer, Request, Web};

/// What a terminal runs: what it is asked to, as an agent does.
pub(super) const READER: &str = "export CATE='{cli}'; : > \"$HOME/reads\"; while :; do \
     if [ -e \"$HOME/look\" ]; then /bin/sh \"$HOME/look\" > \"$HOME/seen\" 2>&1; \
     /bin/rm \"$HOME/look\"; fi; /bin/sleep 0.05; done";

/// The app on a network with one site behind these names, where every page goes
/// through Cate. Names that start with `proxy.` are a proxy at port 3128, and
/// `far.` sites are known only to the proxy.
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
        Self::launch(name, Some(names), &[], site)
    }

    /// Opens a Browser that uses the network of this device itself. Its pages
    /// may name nothing that needs a name server.
    fn direct(
        name: &'static str,
        site: impl Fn(&Request) -> Answer + Send + Sync + 'static,
    ) -> Self {
        Self::launch(name, None, &[], site)
    }

    fn launch(
        name: &'static str,
        names: Option<&[&str]>,
        device: &[(&str, &str)],
        site: impl Fn(&Request) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let mut web = None;
        let mut app = App::launch_program(
            artifact("CATE_E2E_PAGE_APP"),
            name,
            &[],
            Some(&READER.replace("{cli}", artifact("CATE_E2E_CLI").to_str().unwrap())),
            device,
            true,
            |root, _| {
                let secure = certificates::untrusted(&root.join("certificates"));
                let web = web.insert(Web::serve(secure, site));
                // A scenario that releases idle pages does not wait minutes.
                if name == "public-idle" {
                    fs::write(root.join("page-idle-ms"), "1500").unwrap();
                }
                let Some(names) = names else { return };
                let mut network = json!({ "names": {}, "listeners": {} });
                for (at, name) in names.iter().enumerate() {
                    if name.starts_with("far.") {
                        continue;
                    }
                    if name.starts_with("proxy.") {
                        network["listeners"]["10.0.0.2:3128"] =
                            format!("127.0.0.1:{}", web.proxy_port()).into();
                        network["names"][*name] = json!(["10.0.0.2"]);
                        continue;
                    }
                    let address = format!("93.184.216.{}", at + 1);
                    for (public, port) in [(80, web.port()), (443, web.secure_port())] {
                        network["listeners"][format!("{address}:{public}")] =
                            format!("127.0.0.1:{port}").into();
                    }
                    network["names"][*name] = json!([address]);
                }
                fs::write(root.join("network.json"), network.to_string()).unwrap();
            },
        );
        let web = web.unwrap();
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

    /// The page as it is drawn now, as a PNG.
    fn picture(&mut self) -> Vec<u8> {
        self.app.wait_for("the page to be drawn", |app| {
            let at = app.find("AXGroup", "Browser page")?.center();
            let window = app.window()?.id;
            app.driver.page_image(window, at).ok()
        })
    }

    /// Opens the terminal that reads the page, behind the Browser.
    fn open_reader(&mut self) {
        // The shell starts once its terminal is drawn.
        self.app.key("cmd-t");
        self.app.click("AXRadioButton", "Terminal 1");
        let reads = self.app.fixture.root().join("home/reads");
        self.app
            .wait_for("the terminal's shell", |_| reads.exists().then_some(()));
        self.app.click("AXRadioButton", "Browser");
    }

    /// Runs this in the terminal and returns what it printed. Needs
    /// `open_reader`.
    fn run(&mut self, script: &str) -> String {
        let home = self.app.fixture.root().join("home");
        fs::write(home.join("asked"), script).unwrap();
        fs::rename(home.join("asked"), home.join("look")).unwrap();
        self.app.wait_for("the terminal to have run it", |_| {
            (!home.join("look").exists()).then_some(())
        });
        fs::read_to_string(home.join("seen")).unwrap_or_default()
    }

    /// Waits until the page has these words, and returns all it shows. Needs
    /// `open_reader`.
    fn read(&mut self, words: &str) -> String {
        let mut seen = String::new();
        for _ in 0..200 {
            seen = self.run("\"$CATE\" browser snapshot\n");
            if seen.contains(words) {
                return seen;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the page never said {words:?}: {seen}");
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

const LOGIN: &str = "Basic bmFtZTp3b3Jk";

/// Enters this proxy in Settings and goes back to the address field.
fn set_proxy(app: &mut App, proxy: &str) {
    app.open_settings("Advanced");
    app.click("AXTextField", "Browser proxy");
    app.key("cmd-a");
    app.text(proxy);
    app.key("enter");
    let file = app.fixture.root().join("device/browser-settings.json");
    app.wait_for("the proxy to be saved", |_| {
        let saved = fs::read_to_string(&file).ok()?;
        let saved: serde_json::Value = serde_json::from_str(&saved).ok()?;
        (saved["value"]["browserProxyUrl"] == proxy || saved["browserProxyUrl"] == proxy)
            .then_some(())
    });
    app.key("escape");
    app.wait_for("Settings to close", |app| {
        app.find("AXTextField", "Browser proxy")
            .is_none()
            .then_some(())
    });
    app.click("AXTextField", "Web address");
    app.wait_for("the address to take the keyboard", |app| {
        app.find("AXTextField", "Web address")
            .filter(|address| address.focused)
    });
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

#[test]
fn a_site_with_a_certificate_nobody_vouches_for_does_not_open() {
    let mut public = Public::open(
        "public-certificates",
        &["shop.example", "self.example"],
        |request| match (request.host.as_str(), request.path.as_str()) {
            ("shop.example", "/") => Answer::Page(
                "<title>Shop</title><script>
                fetch('https://self.example/').catch(() => say('refused'));
                const other = new WebSocket('wss://self.example/live');
                other.onopen = () => say('opened');
                other.onclose = () => say('closed');
                </script>"
                    .into(),
            ),
            _ => Answer::Page("<title>Reached</title>".into()),
        },
    );
    public.go_to("http://shop.example/");
    for line in ["refused", "closed"] {
        public.hear(line);
    }
    public.app.wait_element("AXButton", "Shop");
    public.app.click("AXTextField", "Web address");
    public.go_to("https://self.example/");
    public.app.wait_element(
        "AXStaticText",
        "The certificate of this site comes from an authority this device does not trust.",
    );
    // There is nothing to press that would open the site anyway.
    public.app.wait_element("AXButton", "Try Again");
    if let Some(folder) = std::env::var_os("CATE_E2E_PICTURES") {
        let picture = public.picture();
        fs::write(PathBuf::from(folder).join("self.example.png"), picture).unwrap();
    }
    // Nothing was asked of it.
    public.heard.extend(public.web.heard());
    assert!(
        !public
            .heard
            .iter()
            .any(|line| line.contains("self.example")),
        "{:?}",
        public.heard
    );
}

#[test]
fn a_site_sees_an_ordinary_browser_and_gets_no_device() {
    let mut public = Public::open("public-identity", &[], |request| {
        match request.path.as_str() {
                "/" => Answer::Full(
                    "200 OK",
                    "Content-Type: text/html\r\nSet-Cookie: visit=first; Secure; HttpOnly\r\n"
                        .into(),
                    web::page(
                        "<title>Identity</title><script>
                    const text = (url, options) => fetch(url, options).then(r => r.text());
                    const refused = async (name, ask) => {
                        const late = new Promise(done => setTimeout(done, 3000, 'no answer'));
                        const answer = ask().then(() => 'allowed', error => error.name);
                        say(`device ${name} ` + await Promise.race([answer, late]));
                    };
                    (async () => {
                        const [agent, language] = (await text('/sent')).split('\\n');
                        say('agent ' + (agent === navigator.userAgent) + ' ' + agent);
                        say('language ' + (language.split(/[,;]/)[0] === navigator.language));
                        say('cookie ' + await text('/cookie'));
                        say('text ' + await text('/squeezed'));
                        say('kept ' + (await text('/kept') === await text('/kept')));
                        say('secure ' + isSecureContext);
                        await refused('camera', () =>
                            navigator.mediaDevices.getUserMedia({ video: true }));
                        await refused('microphone', () =>
                            navigator.mediaDevices.getUserMedia({ audio: true }));
                        await refused('screen', () => navigator.mediaDevices.getDisplayMedia());
                        await refused('clipboard', () => navigator.clipboard.readText());
                        await refused('place', () => new Promise((done, failed) =>
                            navigator.geolocation.getCurrentPosition(done, error =>
                                failed({ name: 'code ' + error.code }))));
                        await refused('usb', () => navigator.usb.requestDevice({ filters: [] }));
                        say('notify ' + await Notification.requestPermission());
                        for (const address of ['file:///etc/hosts',
                                'chrome://settings', 'devtools://devtools/bundled/inspector.html']) {
                            await said;
                            try { location = address; } catch {}
                            await new Promise(done => setTimeout(done, 300));
                            say('stayed ' + address);
                        }
                        await said;
                        location = 'about:memory';
                    })().catch(error => say('failed ' + error));
                    </script>",
                    ),
                ),
                "/sent" => {
                    let sent = |name| request.header(name).unwrap_or_default().to_owned();
                    let text = format!("{}\n{}", sent("user-agent"), sent("accept-language"));
                    Answer::Full("200 OK", String::new(), text.into())
                }
                "/cookie" => {
                    let cookie = request.header("cookie").unwrap_or_default().to_owned();
                    Answer::Full("200 OK", String::new(), cookie.into())
                }
                "/squeezed" => {
                    assert!(request.header("accept-encoding").unwrap().contains("gzip"));
                    let mut squeezed = flate2::write::GzEncoder::new(Vec::new(), Default::default());
                    squeezed.write_all(b"in full").unwrap();
                    let headers = "Content-Encoding: gzip\r\n".to_owned();
                    Answer::Full("200 OK", headers, squeezed.finish().unwrap())
                }
                "/kept" => {
                    let now = format!("{:?}", Instant::now());
                    let headers = "Cache-Control: max-age=600\r\n".to_owned();
                    Answer::Full("200 OK", headers, now.into())
                }
                _ => Answer::Full("404 Not Found", String::new(), Vec::new()),
            }
    });
    // The runtime's own machine, which counts as a secure site.
    let url = format!("http://localhost:{}/", public.web.port());
    public.go_to(&url);
    let agent = public.hear("agent ");
    assert!(agent.starts_with("agent true Mozilla/5.0 "), "{agent}");
    assert!(!agent.to_lowercase().contains("cate"), "{agent}");
    for line in [
        "language true",
        "cookie visit=first",
        "text in full",
        "kept true",
        "secure true",
    ] {
        public.hear(line);
    }
    for (device, refusal) in [
        ("camera", "NotAllowedError"),
        ("microphone", "NotAllowedError"),
        ("screen", ""),
        ("clipboard", "NotAllowedError"),
        ("place", "code 1"),
        ("usb", ""),
    ] {
        let said = public.hear(&format!("device {device} "));
        assert!(
            said.contains(refusal) && !said.contains("allowed") && !said.ends_with("no answer"),
            "{said}"
        );
    }
    assert_eq!(public.hear("notify "), "notify denied");
    for address in [
        "file:///etc/hosts",
        "chrome://settings",
        "devtools://devtools/bundled/inspector.html",
    ] {
        public.hear(&format!("stayed {address}"));
    }
    // Chromium goes to an empty page instead.
    public.app.wait_element(
        "AXStaticText",
        "This page went to an address that Cate cannot open.",
    );
    assert_eq!(
        public
            .heard
            .iter()
            .filter(|line| line.ends_with("/kept"))
            .count(),
        1
    );
}

#[test]
fn the_proxy_from_settings_carries_every_page_of_a_workspace_elsewhere() {
    let mut public = Public::open("public-proxy", &["far.example", "proxy.example"], |_| {
        Answer::Page("<title>Far away</title>".into())
    });
    set_proxy(&mut public.app, "http://name:word@proxy.example:3128");
    public.go_to("http://far.example/plain");
    public.hear(&format!("proxy GET http://far.example/plain {LOGIN}"));
    public.app.wait_element("AXButton", "Behind the proxy");
    public.app.click("AXTextField", "Web address");
    public.go_to("https://far.example/");
    public.hear(&format!("proxy CONNECT far.example:443 {LOGIN}"));

    // Cate itself speaks to plain HTTP proxies only, and goes around none.
    set_proxy(&mut public.app, "https://name:word@proxy.example:3128");
    public.heard.extend(public.web.heard());
    public.heard.clear();
    public.go_to("http://far.example/refused");
    public.app.wait_element("AXButton", "far.example");
    public.heard.extend(public.web.heard());
    assert!(public.heard.is_empty(), "{:?}", public.heard);
    let log = fs::read_to_string(public.app.fixture.root().join("desktop.log")).unwrap();
    assert!(!log.contains("word") && !log.contains(LOGIN), "{log}");
}

#[test]
fn a_file_from_a_workspace_elsewhere_is_saved_on_this_device() {
    let mut public = Public::open("public-file", &["files.example"], |request| {
        match request.path.as_str() {
            "/report" => Answer::Full(
                "200 OK",
                "Content-Disposition: attachment; filename=report.txt\r\n".into(),
                b"from far away".to_vec(),
            ),
            _ => Answer::Page("<script>location = '/report'</script>".into()),
        }
    });
    public.go_to("http://files.example/");
    public.app.wait_element("AXButton", "report.txt, 13 B");
    let folder = public.app.fixture.root().join("home/Downloads");
    let files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|file| fs::read_to_string(file.unwrap().path()).unwrap())
        .collect();
    assert_eq!(files, ["from far away"]);
}

/// Tells the site which packets a page of it could send beside its
/// connections: calls between browsers and QUIC.
const AROUND: &str = "<title>Around</title><script>
    const port = Number(new URLSearchParams(location.search).get('port'));
    const call = new RTCPeerConnection({ iceServers: [{ urls: `stun:127.0.0.1:${port}` }] });
    call.createDataChannel('any');
    call.createOffer().then(offer => call.setLocalDescription(offer));
    const quic = new WebTransport(`https://127.0.0.1:${port}/`);
    quic.ready.catch(() => {});
    setTimeout(() => say('tried'), 4000);
    </script>";

#[test]
fn nothing_goes_around_the_way_of_a_workspace_elsewhere() {
    let packets = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    packets.set_nonblocking(true).unwrap();
    let port = packets.local_addr().unwrap().port();
    let mut public = Public::open("public-around", &[], |request| {
        match request.path.starts_with("/?") {
            true => Answer::Page(AROUND.into()),
            false => Answer::Full("404 Not Found", String::new(), Vec::new()),
        }
    });
    let url = format!("http://localhost:{}/?port={port}", public.web.port());
    public.go_to(&url);
    public.hear("tried");
    let heard = packets.recv_from(&mut [0; 2048]);
    assert!(heard.is_err(), "a packet went around Cate: {heard:?}");
}

#[test]
fn a_workspace_here_uses_the_network_of_this_device_with_its_proxy() {
    let packets = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    packets
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let udp = packets.local_addr().unwrap().port();
    let mut public = Public::direct("direct-network", |request| {
        match request.path.starts_with("/?") {
            true => Answer::Page(AROUND.into()),
            false => Answer::Full("404 Not Found", String::new(), Vec::new()),
        }
    });
    let site = public.web.port();
    public.go_to(&format!("http://localhost:{site}/?port={udp}"));
    public.hear("tried");
    // The packets the other test does not hear do exist.
    packets.recv_from(&mut [0; 2048]).unwrap();

    let proxy = public.web.proxy_port();
    set_proxy(
        &mut public.app,
        &format!("http://name:word@127.0.0.1:{proxy}"),
    );
    public.go_to("http://far.example/plain");
    public.hear(&format!("proxy GET http://far.example/plain {LOGIN}"));
    public.app.wait_element("AXButton", "Behind the proxy");

    // A proxy has to prove who it is before it gets anything.
    set_proxy(
        &mut public.app,
        &format!("https://name:word@127.0.0.1:{proxy}"),
    );
    public.heard.extend(public.web.heard());
    public.heard.clear();
    public.go_to("http://far.example/refused");
    public.app.wait_element("AXButton", "far.example");
    public.heard.extend(public.web.heard());
    assert!(public.heard.is_empty(), "{:?}", public.heard);
    let log = fs::read_to_string(public.app.fixture.root().join("desktop.log")).unwrap();
    assert!(!log.contains("word") && !log.contains(LOGIN), "{log}");
}

#[test]
fn a_snapshot_reads_a_page_with_unnamed_sections() {
    let mut public = Public::open("public-section", &["section.example"], |_| {
        Answer::Page("<title>S</title><section><p>Inside a section</p></section>".into())
    });
    public.open_reader();
    public.app.click("AXTextField", "Web address");
    public
        .app
        .wait_for("the address to take the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|address| address.focused)
        });
    public.go_to("http://section.example/");
    public.read("Inside a section");
}

#[test]
fn a_browser_that_starts_asks_nothing_outside() {
    // The proxy is set before Chromium starts, so that whatever it asks by
    // itself is heard here.
    let proxy = r#"{"browserProxyUrl":"http://name:word@proxy.example:3128"}"#;
    let mut public = Public::launch(
        "public-quiet",
        Some(&["far.example", "proxy.example"]),
        &[("browser-settings.json", proxy)],
        |_| Answer::Page("<title>Far away</title>".into()),
    );
    public.go_to("http://far.example/plain");
    public.hear(&format!("proxy GET http://far.example/plain {LOGIN}"));
    // Chromium's own services ask within a second of the start; this is what
    // there is to wait for when nothing may happen.
    std::thread::sleep(std::time::Duration::from_secs(10));
    public.heard.extend(public.web.heard());
    assert!(
        public
            .heard
            .iter()
            .all(|line| line.contains("far.example/")),
        "{:?}",
        public.heard
    );
}
