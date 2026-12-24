//! Public websites in a Browser, drawn by the real page host. The names and
//! addresses are public, the sites are listeners on this machine.

mod certificates;
mod web;

use super::{App, artifact};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use certificates::{Certificates, Kind};
use serde_json::json;
use std::{
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Instant,
};
use web::{Answer, Request, Web};

/// What a terminal runs: it reads the page as an agent does, when asked.
const READER: &str = ": > \"$HOME/reads\"; while :; do if [ -e \"$HOME/look\" ]; then \
     '{cli}' browser snapshot > \"$HOME/seen\" 2>&1; /bin/rm \"$HOME/look\"; \
     fi; /bin/sleep 0.05; done";

/// The app on a network with one site behind these names. Those that start
/// with `h2.` speak HTTP/2, with `proxy.` they are a proxy at port 3128, and
/// `far.` sites are known only to the proxy.
struct Public {
    app: App,
    web: Web,
    heard: Vec<String>,
}

/// What a page host built for tests tries once, before it opens a page.
fn reach(root: &Path, port: u16) -> String {
    let home = root.join("home");
    fs::write(home.join("secret"), "private").unwrap();
    let home = home.display();
    format!(
        "read {home}/secret\nlist {home}\nwrite {home}/written\nrun /usr/bin/true\n\
         connect 127.0.0.1:{port}\nsocket /var/run/mDNSResponder\n"
    )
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
        names: &[(&str, Kind)],
        site: impl Fn(&Request) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let mut web = None;
        let mut app = App::launch_program(
            artifact("CATE_E2E_PAGE_APP"),
            name,
            &[],
            Some(&READER.replace("{cli}", artifact("CATE_E2E_CLI").to_str().unwrap())),
            &[],
            true,
            |root, _| {
                let certificates = Certificates::make(&root.join("certificates"), names);
                let web = web.insert(Web::serve(&certificates, site));
                let mut network = json!({ "names": {}, "listeners": {} });
                for (at, (name, _)) in names.iter().enumerate() {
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
                    let secure = if name.starts_with("h2.") {
                        web.fast_port()
                    } else {
                        web.secure_port()
                    };
                    for (public, port) in [(80, web.port()), (443, secure)] {
                        network["listeners"][format!("{address}:{public}")] =
                            format!("127.0.0.1:{port}").into();
                    }
                    network["names"][*name] = json!([address]);
                }
                network["proxy_authority"] = json!(certificates.authority());
                fs::write(root.join("network.json"), network.to_string()).unwrap();
                // Only a page host built for tests looks for this file.
                let data = DataPaths::new(root).unwrap();
                let paths = WorkspacePaths::new(&root.join("project"), &data).unwrap();
                let profile = data
                    .device
                    .join("browser")
                    .join(format!("local-{}", paths.runtime_id()));
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&profile)
                    .unwrap();
                fs::copy(certificates.authority(), profile.join("test-authority.pem")).unwrap();
                fs::write(profile.join("test-reach"), reach(root, web.port())).unwrap();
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
        self.app.click("AXRadioButton", "Terminal");
        let reads = self.app.fixture.root().join("home/reads");
        self.app
            .wait_for("the terminal's shell", |_| reads.exists().then_some(()));
        self.app.click("AXRadioButton", "Browser");
    }

    /// Waits until the page has these words, and returns all it shows. Needs
    /// `open_reader`.
    fn read(&mut self, words: &str) -> String {
        let home = self.app.fixture.root().join("home");
        self.app
            .wait_for(&format!("the page to say {words:?}"), |app| {
                fs::write(home.join("look"), "").unwrap();
                app.wait_for("the terminal to read the page", |_| {
                    (!home.join("look").exists()).then_some(())
                });
                fs::read_to_string(home.join("seen"))
                    .ok()
                    .filter(|seen| seen.contains(words))
            })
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
        &[
            ("news.example", Kind::Good),
            ("www.news.example", Kind::Good),
            ("cdn.news.example", Kind::Good),
        ],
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
fn a_site_opens_only_with_a_certificate_that_is_valid_for_it() {
    let mut public = Public::open(
        "public-certificates",
        &[
            ("shop.example", Kind::Good),
            ("old.example", Kind::Expired),
            ("wrong.example", Kind::Other),
            ("self.example", Kind::SelfSigned),
        ],
        |request| match (request.host.as_str(), request.path.as_str()) {
            ("shop.example", "/live") => Answer::Echo,
            ("shop.example", "/") => Answer::Page(
                "<title>Secure shop</title><script>
                const socket = new WebSocket('wss://shop.example/live');
                socket.onopen = () => socket.send('hello');
                socket.onmessage = event => say('socket ' + event.data);
                fetch('https://old.example/').catch(() => say('refused'));
                const other = new WebSocket('wss://self.example/live');
                other.onopen = () => say('opened');
                other.onclose = () => say('closed');
                </script>"
                    .into(),
            ),
            _ => Answer::Page("<title>Reached</title>".into()),
        },
    );
    public.go_to("https://shop.example/");
    for line in ["socket hello", "refused", "closed"] {
        public.hear(line);
    }
    public.app.wait_element("AXButton", "Secure shop");
    public.open_reader();
    for (site, reason) in [
        ("old.example", "has expired"),
        ("wrong.example", "belongs to another site"),
        (
            "self.example",
            "comes from an authority this device does not trust",
        ),
    ] {
        public.app.click("AXTextField", "Web address");
        public.go_to(&format!("https://{site}/"));
        let page = public.read(&format!("The certificate of this site {reason}"));
        // There is nothing to press that would open the site anyway.
        assert!(!page.contains("button") && !page.contains("link"), "{page}");
        if let Some(folder) = std::env::var_os("CATE_E2E_PICTURES") {
            let picture = public.picture();
            fs::write(PathBuf::from(folder).join(format!("{site}.png")), picture).unwrap();
        }
    }
    // Nothing was asked of the three.
    public.heard.extend(public.web.heard());
    assert_eq!(public.heard, ["shop.example/", "shop.example/live"]);
}

#[test]
fn a_site_sees_an_ordinary_browser_and_gets_no_device() {
    let mut public = Public::open(
        "public-identity",
        &[("app.example", Kind::Good), ("h2.example", Kind::Good)],
        |request| match request.path.as_str() {
            "/" => Answer::Full(
                "200 OK",
                "Content-Type: text/html\r\nSet-Cookie: visit=first; Secure; HttpOnly\r\n".into(),
                web::page(
                    "<title>Identity</title><script>
                    const text = (url, options) => fetch(url, options).then(r => r.text());
                    (async () => {
                        const [agent, language] = (await text('/sent')).split('\\n');
                        say('agent ' + (agent === navigator.userAgent) + ' ' + agent);
                        say('language ' + (language.split(/[,;]/)[0] === navigator.language));
                        say('cookie ' + await text('/cookie'));
                        say('text ' + await text('/squeezed'));
                        say('kept ' + (await text('/kept') === await text('/kept')));
                        say('protocol ' + await text('https://h2.example/'));
                        const device = ['bluetooth', 'clipboard', 'geolocation', 'hid',
                            'mediaDevices', 'permissions', 'serial', 'usb', 'wakeLock', 'xr'];
                        say('device ' + device.filter(name => navigator[name]).join());
                        say('notify ' + ('Notification' in window));
                        for (const address of ['file:///etc/hosts', 'about:memory',
                                'resource:///about-memory.html', 'chrome://allowcert']) {
                            await said;
                            try { location = address; } catch {}
                            await new Promise(done => setTimeout(done, 300));
                            say('stayed ' + address);
                        }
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
        },
    );
    public.go_to("https://app.example/");
    let agent = public.hear("agent ");
    assert!(agent.starts_with("agent true Mozilla/5.0 "), "{agent}");
    assert!(!agent.to_lowercase().contains("cate"), "{agent}");
    for line in [
        "language true",
        "cookie visit=first",
        "text in full",
        "kept true",
        "protocol HTTP/2.0",
    ] {
        public.hear(line);
    }
    assert_eq!(public.hear("device "), "device ");
    assert_eq!(public.hear("notify "), "notify false");
    for address in [
        "file:///etc/hosts",
        "about:memory",
        "resource:///about-memory.html",
        "chrome://allowcert",
    ] {
        public.hear(&format!("stayed {address}"));
    }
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
fn the_proxy_from_settings_carries_every_page() {
    const LOGIN: &str = "Basic bmFtZTp3b3Jk";
    let mut public = Public::open(
        "public-proxy",
        &[
            ("far.example", Kind::Good),
            ("proxy.example", Kind::Good),
            ("proxy.wrong", Kind::Other),
        ],
        |_| Answer::Page("<title>Far away</title><script>say('arrived')</script>".into()),
    );
    let set = |public: &mut Public, proxy: &str| {
        public
            .app
            .open_settings("Device Tools settings", "Browser Settings");
        public.app.click("AXTextField", "Proxy");
        public.app.key("cmd-a");
        public.app.text(proxy);
        public.app.key("enter");
        let file = public
            .app
            .fixture
            .root()
            .join("device/browser-settings.json");
        public.app.wait_for("the proxy to be saved", |_| {
            let saved = fs::read_to_string(&file).ok()?;
            let saved: serde_json::Value = serde_json::from_str(&saved).ok()?;
            (saved["value"]["browserProxyUrl"] == proxy || saved["browserProxyUrl"] == proxy)
                .then_some(())
        });
        public.app.key("escape");
        public.app.wait_for("Settings to close", |app| {
            app.find("AXTextField", "Proxy").is_none().then_some(())
        });
        public.app.click("AXTextField", "Web address");
        public
            .app
            .wait_for("the address to take the keyboard", |app| {
                app.find("AXTextField", "Web address")
                    .filter(|address| address.focused)
            });
    };

    set(&mut public, "https://name:word@proxy.example:3128");
    public.go_to("https://far.example/");
    public.hear(&format!("proxy CONNECT far.example:443 {LOGIN}"));
    public.hear("arrived");
    public.app.wait_element("AXButton", "Far away");

    // Its certificate is not for this name.
    set(&mut public, "https://name:word@proxy.wrong:3128");
    public.heard.extend(public.web.heard());
    public.heard.clear();
    public.go_to("https://far.example/refused");
    public.app.wait_element("AXButton", "far.example");
    public.heard.extend(public.web.heard());
    assert!(public.heard.is_empty(), "{:?}", public.heard);

    set(&mut public, "http://name:word@proxy.example:3128");
    public.go_to("http://far.example/plain");
    public.hear(&format!("proxy GET http://far.example/plain {LOGIN}"));
    public.app.wait_element("AXButton", "Behind the proxy");
    let log = fs::read_to_string(public.app.fixture.root().join("desktop.log")).unwrap();
    assert!(!log.contains("word") && !log.contains(LOGIN), "{log}");
}

#[test]
fn a_page_host_reaches_no_files_programs_or_other_connections() {
    let mut public = Public::open("public-confined", &[("shop.example", Kind::Good)], |_| {
        Answer::Page(
            "<title>Shop</title><p style='font: 20px Helvetica'>Text</p><script>
            const keep = indexedDB.open('kept');
            keep.onsuccess = () => say('stored');
            keep.onerror = () => say('not stored');
            </script>"
                .into(),
        )
    });
    public.go_to("https://shop.example/");
    // Its own profile and its connector still work.
    public.hear("stored");
    public.app.wait_element("AXButton", "Shop");
    let browser = public.app.fixture.root().join("device/browser");
    let reached = fs::read_dir(browser)
        .unwrap()
        .find_map(|profile| fs::read_to_string(profile.unwrap().path().join("test-reached")).ok())
        .expect("what the page host reached");
    assert_eq!(reached.lines().count(), 6, "{reached}");
    assert!(
        reached
            .lines()
            .all(|line| line.ends_with(": PermissionDenied")),
        "{reached}"
    );
    assert!(!public.app.fixture.root().join("home/written").exists());
}

#[test]
fn a_snapshot_reads_a_page_with_unnamed_sections() {
    let mut public = Public::open("public-section", &[("section.example", Kind::Good)], |_| {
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
    public.go_to("https://section.example/");
    public.read("Inside a section");
}
