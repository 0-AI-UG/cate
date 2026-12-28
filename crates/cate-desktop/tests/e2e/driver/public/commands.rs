//! Every `cate browser` command once, typed in a terminal, on a real page.

use super::{Answer, Public};
use std::{fs, time::Instant};

const PAGE: &str = r#"<title>Commands</title>
<style>body{margin:0;height:4000px}#pad{height:60px;background:#ccc}</style>
<div id=pad>pad</div>
<button onclick="say('pressed')" ondblclick="say('twice')" onmouseenter="say('hovered')"
 oncontextmenu="say('context');return false" onauxclick="if(event.button===1)say('middle')">Press me</button>
<input aria-label="Name" oninput="say('name is '+this.value)">
<input type=checkbox aria-label="Agree" onchange="say('agreed '+this.checked)">
<select aria-label="Color" onchange="say('color is '+this.value)"><option>red</option><option>blue</option></select>
<a href="/next">Next page</a>
<button onclick="say('answered '+confirm('Sure?'))">Ask</button>
<input type=file aria-label="Pick" onchange="say('got '+this.files[0].name)">
<p id=out></p>
<script>
const already = new Set();
function say(what) { if (!already.has(what)) { already.add(what); out.append(what + '; '); } }
console.log('hello from the console');
fetch('/data');
addEventListener('keydown', event => say('key ' + event.key));
addEventListener('scroll', () => say('scrolled'));
let from = 0;
pad.onmousedown = event => from = event.clientX;
pad.onmouseup = event => { if (event.clientX - from > 50) say('dragged'); };
</script>"#;

impl Public {
    /// What the terminal printed for `cate browser` with these words. Needs
    /// `open_reader`.
    fn cate(&mut self, words: &str) -> String {
        let script = format!("\"$CATE\" browser {words}\necho \"exit $?\"\n");
        self.run(&script)
    }

    /// The command succeeds and prints this.
    fn does(&mut self, words: &str, prints: &str) -> String {
        let said = self.cate(words);
        assert!(
            said.contains(prints) && said.ends_with("exit 0\n"),
            "cate browser {words}: {said}"
        );
        said
    }

    /// The page says this, as `cate browser wait` sees it.
    fn says(&mut self, what: &str) {
        self.does(&format!("wait --text '{what}'"), "waitFor: verified");
    }

    /// The id a snapshot or a match gives the first element so named.
    fn id(&mut self, locator: &str) -> String {
        let found = self.does(&format!("find {locator}"), "id=");
        let from = found.split("id=").nth(1).unwrap();
        from.chars().take_while(char::is_ascii_digit).collect()
    }
}

#[test]
fn each_command_of_an_agent_works_on_a_real_page() {
    let mut public = Public::open(
        "public-commands",
        &["agent.example"],
        |request| match request.path.as_str() {
            "/next" => Answer::Page("<title>Next</title><p>The next page</p>".into()),
            "/file" => Answer::Full(
                "200 OK",
                "Content-Disposition: attachment; filename=\"given.txt\"\r\n".into(),
                b"given".to_vec(),
            ),
            "/data" => Answer::Page("data".into()),
            _ => Answer::Page(PAGE.into()),
        },
    );
    fs::write(public.app.project().join("up.txt"), "up").unwrap();
    public.open_reader();
    public.app.click("AXTextField", "Web address");
    public
        .app
        .wait_for("the address to take the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|address| address.focused)
        });
    public.go_to("http://agent.example/");
    public.read("Press me");

    // Reading.
    public.does("snapshot", "Press me");
    public.does("find --role button --name 'Press me'", "Press me");
    let link = public.id("--role link --name 'Next page'");
    public.does(&format!("attr {link} href"), "/next");
    public.does("screenshot", ".cate/tmp/screenshot");
    public.does("console", "hello from the console");
    public.does("network", "/data");

    // Acting.
    public.does(
        "click --role button --name 'Press me'",
        "- text \"pressed;\"",
    );
    public.says("pressed");
    public.does(
        "click --role button --name 'Press me' --count 2",
        "click: dispatched",
    );
    public.says("twice");
    public.does(
        "click --role button --name 'Press me' --button right",
        "click: dispatched",
    );
    public.says("context");
    public.does(
        "click --role button --name 'Press me' --button middle",
        "click: dispatched",
    );
    public.says("middle");
    public.does("hover --role button --name 'Press me'", "hover: dispatched");
    public.says("hovered");
    public.does("fill --role textbox --name Name ada", "setValue: verified");
    public.says("name is ada");
    public.does("type ' l'", "typeText: dispatched");
    public.says("name is ada l");
    public.does("press Escape", "pressKey: dispatched");
    public.says("key Escape");
    public.does("check --role checkbox --name Agree", "setChecked: verified");
    public.says("agreed true");
    public.does("select --role combobox --name Color blue", "");
    public.says("color is blue");
    let red = public.id("--role option --name red");
    public.does(&format!("click {red}"), "click: dispatched");
    public.says("color is red");
    public.does("drag '[10,30]' '[300,30]'", "drag: dispatched");
    public.says("dragged");
    let button = public.id("--role button --name Ask");
    public.does(&format!("select-text {button} Ask --cursor after"), "");
    public.does("snapshot --tab t1", "Press me");
    let refused = public.cate("snapshot --tab t2");
    assert!(refused.contains("browser-tab-changed"), "{refused}");
    public.does(&format!("click {button}"), "dialog");
    public.does("dialog accept", "Accepted");
    public.says("answered true");
    public.does(
        "upload --role button --name Pick up.txt",
        "upload: verified",
    );
    public.says("got up.txt");
    public.does("scroll down", "scroll: dispatched");
    public.says("scrolled");
    public.does("viewport mobile", "");
    public.does("viewport compact", "");

    // Files.
    public.does("downloads", "(no downloads)");
    public.does("download /file", "accepted");
    let mut listed = String::new();
    for _ in 0..50 {
        listed = public.does("downloads", "given.txt");
        if listed.contains("completed") {
            break;
        }
    }
    assert!(listed.contains("completed"), "{listed}");

    // A docked panel has no size of its own.
    let refused = public.cate("resize 800 600");
    assert!(refused.contains("Docked"), "{refused}");

    // Moving between pages and tabs.
    public.does("goto http://agent.example/next", "navigation");
    public.does("wait --url '**/next'", "waitFor: verified");
    public.does("wait --text 'The next page'", "waitFor: verified");
    public.does("back", "Press me");
    public.does("wait --url 'http://agent.example/'", "waitFor: verified");
    public.does("forward", "The next page");
    public.does("wait --url '*/next'", "waitFor: verified");
    public.does("reload", "The next page");
    public.does("tab new http://agent.example/", "t2");
    public.does("tab list", "*t2");
    public.does("tab select t1", "t1");
    public.does("tab list", "*t1");
    public.does("tab close t2", "closed");
    let left = public.does("tab list", "*t1");
    assert!(!left.contains("t2"), "{left}");
}

#[test]
fn an_agent_drives_a_browser_that_was_never_drawn() {
    let mut public = Public::open("public-unshown", &["agent.example"], |request| {
        Answer::Page(match request.path.as_str() {
            "/next" => "<title>Next</title><p>The next page</p>\
                <button onclick=\"this.textContent='Unshown pressed'\">Unshown press</button>"
                .into(),
            _ => PAGE.into(),
        })
    });
    public.open_reader();
    // Behind the terminal's tab the Browser was never asked for a page.
    public.app.click("AXRadioButton", "Terminal 1");
    public.does("goto http://agent.example/", "navigation");
    public.does("snapshot", "Press me");
    // In a workspace that is not shown.
    let other = public.app.fixture.root().join("other");
    fs::create_dir(&other).unwrap();
    public.app.open_folder(&other);
    public.does("goto http://agent.example/next", "navigation");
    public.does("snapshot", "The next page");
    public.does(
        "click --role button --name 'Unshown press'",
        "click: dispatched",
    );
    public.does("snapshot", "Unshown pressed");
}

/// A button that moves, on a page that has replaced a clock.
fn moving_with(clocks: &str) -> String {
    format!(
        "<title>Clocks</title><style>button {{ position: relative }}</style>\
         <button id=moving onclick=\"out.append('moved pressed')\">Moving control</button>\
         <p id=out></p><script>\
         const every = setInterval.bind(window);\
         every(() => moving.style.left = performance.now() * 0.7 % 300 + 'px', 4);\
         {clocks}</script>"
    )
}

#[test]
fn a_page_that_replaces_its_clocks_is_not_clicked_while_its_target_moves() {
    let mut public = Public::open("public-clocks", &["agent.example"], |request| {
        Answer::Page(match request.path.as_str() {
            // Two frames that pass at once.
            "/at-once" => moving_with("window.requestAnimationFrame = then => then(0);"),
            // A wait that never ends.
            "/never" => moving_with("window.requestAnimationFrame = window.setTimeout = () => 0;"),
            _ => PAGE.into(),
        })
    });
    public.open_reader();
    public.does("goto http://agent.example/at-once", "navigation");
    public.refused(
        "click --role button --name 'Moving control' --timeout 0",
        "element-not-stable",
    );
    public.does("goto http://agent.example/never", "navigation");
    public.refused(
        "click --role button --name 'Moving control' --timeout 0",
        "cate: Browser panel",
    );
    let page = public.cate("snapshot");
    assert!(!page.contains("moved pressed"), "{page}");
}

#[test]
fn an_agent_reads_and_uses_the_frame_of_another_site() {
    let hosts = ["agent.example", "other.example"];
    let mut public = Public::open("public-frames", &hosts, |request| {
        Answer::Page(match request.path.as_str() {
            "/inner" => "<button onclick=\"this.textContent='Inner pressed'\">Inner press</button>\
                <input aria-label='Inner name' oninput=\"out.textContent='typed '+this.value\">\
                <p id=out></p>"
                .into(),
            _ => "<button>Outer</button><div style='height:900px'></div>\
                <iframe title=Inner src='http://other.example/inner' width=400 height=300></iframe>"
                .into(),
        })
    });
    public.open_reader();
    public.app.click("AXTextField", "Web address");
    public
        .app
        .wait_for("the address to take the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|address| address.focused)
        });
    public.go_to("http://agent.example/");
    public.read("Inner press");
    public.does("find --role button --name 'Inner press'", "Inner press");
    public.does(
        "click --role button --name 'Inner press'",
        "click: dispatched",
    );
    public.says("Inner pressed");
    public.does(
        "fill --role textbox --name 'Inner name' ada",
        "setValue: verified",
    );
    public.says("typed ada");
    let id = public.id("--role textbox --name 'Inner name'");
    public.does(&format!("attr {id} value"), "ada");
    public.does(&format!("snapshot {id}"), "Inner name");
}

#[test]
fn an_idle_page_is_released_and_typed_text_is_not() {
    let mut public = Public::open("public-idle", &["agent.example"], |_| {
        Answer::Page("<input aria-label='Name'>".into())
    });
    public.app.click("AXTextField", "Web address");
    public
        .app
        .wait_for("the address to take the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|address| address.focused)
        });
    public.go_to("http://agent.example/");
    public.hear("agent.example/");
    public.app.wait_element("AXGroup", "Browser page");
    let away = |public: &mut Public| {
        public.app.key("cmd-t");
        std::thread::sleep(std::time::Duration::from_secs(5));
        public.app.click("AXRadioButton", "Browser");
        std::thread::sleep(std::time::Duration::from_secs(2));
    };
    away(&mut public);
    // Released, so shown again it asks the site once more.
    public.hear("agent.example/");
    public.app.click("AXGroup", "Browser page");
    public.app.key("tab");
    public.app.text("kept");
    public.web.heard();
    away(&mut public);
    let again = public.web.heard();
    assert!(
        !again.iter().any(|said| said == "agent.example/"),
        "{again:?}"
    );
}

#[test]
fn an_agent_shows_its_pointer_and_stops_when_the_person_uses_the_page() {
    let mut public = Public::open("public-takeover", &["agent.example"], |_| {
        Answer::Page(PAGE.into())
    });
    public.open_reader();
    public.app.click("AXTextField", "Web address");
    public
        .app
        .wait_for("the address to take the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|address| address.focused)
        });
    public.go_to("http://agent.example/");
    public.read("Press me");
    assert!(public.app.find("AXImage", "Agent pointer").is_none());
    // Reading the page moves no pointer.
    public.does("click --role button --name 'Press me'", "click: dispatched");
    public.app.wait_element("AXImage", "Agent pointer");

    public.run(
        "(\"$CATE\" browser wait --text never-there --timeout 8000; echo \"exit $?\") \
         > \"$HOME/waited\" 2>&1 &\n",
    );
    let waited = public.app.fixture.root().join("home/waited");
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(fs::read_to_string(&waited).unwrap_or_default(), "");
    let clicked = Instant::now();
    public.app.click("AXGroup", "Browser page");
    let said = public.app.wait_for("the agent's wait to end", |_| {
        fs::read_to_string(&waited)
            .ok()
            .filter(|said| said.contains("exit "))
    });
    assert!(said.contains("preempted-by-user"), "{said}");
    assert!(clicked.elapsed().as_secs() < 5, "{said}");
    public.app.wait_for("the pointer to leave", |app| {
        app.find("AXImage", "Agent pointer").is_none().then_some(())
    });
    // What the agent does next works again.
    public.does("click --role button --name 'Press me'", "click: dispatched");
    public.app.wait_element("AXImage", "Agent pointer");
}

/// Opens one page in the Browser with a terminal whose `cate` drives it.
fn opened(name: &'static str, title: &str, page: &'static str) -> Public {
    let mut public = Public::open(name, &["agent.example"], move |_| Answer::Page(page.into()));
    public.open_reader();
    public.app.click("AXTextField", "Web address");
    public
        .app
        .wait_for("the address to take the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|address| address.focused)
        });
    public.go_to("http://agent.example/");
    public.read(title);
    public
}

impl Public {
    /// The command fails and prints this.
    fn refused(&mut self, words: &str, prints: &str) -> String {
        let said = self.cate(words);
        assert!(
            said.contains(prints) && !said.ends_with("exit 0\n"),
            "cate browser {words}: {said}"
        );
        said
    }
}

const TARGETS: &str = r##"<title>Targets</title><style>
body { margin: 8px; font: 16px monospace } button, input { height: 30px; margin: 10px }
#moving { position: relative }
.box { position: relative; display: inline-block } .box > div { position: absolute; inset: 0; background: #ccc }
#narrow { width: 90px }</style>
<button id=moving onclick="say('moved one pressed')">Moving control</button><br>
<span class=box><button onclick="say('transient pressed')">Temporary cover target</button><div id=soon></div></span><br>
<span class=box><button onclick="say('persistent pressed')">Persistent cover target</button><div id=consent>consent</div></span><br>
<input type=checkbox aria-label="Prevented checkbox" onclick="event.preventDefault()">
<div id=narrow><a href="#" onclick="say('wrapped pressed');return false">Wrapped target</a></div>
<p id=out></p><script>
function say(what) { out.append(what + '; '); }
addEventListener('pointerdown', () => 0);
// By the clock: an animation stands still while a busy Mac draws no frames.
setInterval(() => moving.style.left = performance.now() * 0.7 % 300 + 'px', 4);
function uncover() { setTimeout(() => soon.remove(), 700); }
</script><button onclick="uncover();say('armed')">Arm</button>"##;

#[test]
fn an_agent_is_refused_a_target_that_moves_or_is_covered_and_a_check_that_does_not_take() {
    let mut public = opened("public-targets", "Moving control", TARGETS);
    public.refused(
        "click --role button --name 'Moving control' --timeout 0",
        "element-not-stable",
    );
    public.does(
        "click --role link --name 'Wrapped target' --exact",
        "click: dispatched",
    );
    public.says("wrapped pressed");
    public.does(
        "click --role button --name Arm --exact",
        "click: dispatched",
    );
    public.does(
        "click --role button --name 'Temporary cover target' --timeout 3000",
        "click: dispatched",
    );
    public.says("transient pressed");
    let said = public.refused(
        "click --role button --name 'Persistent cover target' --timeout 300",
        "covered by <div#consent>",
    );
    assert!(said.contains("dismiss"), "{said}");
    public.refused(
        "check --role checkbox --name 'Prevented checkbox'",
        "browser-check-postcondition-failed",
    );
    let page = public.does("snapshot", "wrapped pressed");
    assert!(!page.contains("moved one pressed"), "{page}");
    assert!(!page.contains("persistent pressed"), "{page}");
}

const LOCATORS: &str = r##"<title>Locators</title>
<button>Save draft</button><button>Save</button><a href="#">Saved   items</a>
<input aria-label="Focused textbox" autofocus><input aria-label="Email">"##;

/// The role and name of each line `find` printed.
fn found(said: &str) -> Vec<String> {
    (said.lines())
        .filter_map(|line| line.trim_start().strip_prefix("- "))
        .map(|line| line.split(" [").next().unwrap().to_owned())
        .collect()
}

#[test]
fn an_agent_finds_controls_by_part_of_a_name_or_exactly() {
    let mut public = opened("public-locators", "Save draft", LOCATORS);
    for (locator, wanted) in [
        (
            "--role Button --name save",
            vec!["button \"Save draft\"", "button \"Save\""],
        ),
        ("--name 'saved items'", vec!["link \"Saved items\""]),
        (
            "--role textbox",
            vec!["textbox \"Focused textbox\"", "textbox \"Email\""],
        ),
        ("--role button --name Save --exact", vec!["button \"Save\""]),
    ] {
        let said = public.does(&format!("find {locator}"), "id=");
        assert_eq!(found(&said), wanted, "{said}");
    }
    let none = public.cate("find --role button --name save --exact");
    assert!(found(&none).is_empty(), "{none}");
}

/// A line of a snapshot without the number of its element.
fn without_id(line: &str) -> String {
    let Some((label, flags)) = line.split_once(" [") else {
        return line.to_owned();
    };
    let kept: Vec<&str> = (flags.trim_end_matches(']').split(", "))
        .filter(|flag| !flag.starts_with("id="))
        .collect();
    match kept.is_empty() {
        true => label.to_owned(),
        false => format!("{label} [{}]", kept.join(", ")),
    }
}

const STATES: &str = r##"<title>States</title>
<div><div></div></div><a href="#">Docs</a><p>Some prose</p>
<label><input type=checkbox autofocus> Remember me</label>
<button aria-expanded=false aria-level=2>Menu</button>"##;

#[test]
fn a_snapshot_names_controls_with_their_states_and_leaves_out_empty_containers() {
    let mut public = opened("public-states", "Some prose", STATES);
    let said = public.does("snapshot", "Remember me");
    let rows: Vec<String> = (said.lines())
        .map(str::trim_start)
        .filter(|line| line.starts_with("- "))
        .map(without_id)
        .collect();
    assert_eq!(
        rows,
        [
            "- link \"Docs\"",
            "- text \"Some prose\"",
            "- checkbox \"Remember me\" [focused]",
            "- button \"Menu\" [collapsed, level=2]",
        ],
        "{said}"
    );
}

const DURABLE: &str = r##"<title>Durable</title>
<button onclick="document.title = 'Pressed original'">Durable original</button>
<button onclick="this.after(Object.assign(document.createElement('button'), { textContent: 'New sibling' }))">Add sibling</button>"##;

#[test]
fn an_element_id_of_an_earlier_snapshot_still_works_and_an_unknown_one_is_refused() {
    let mut public = opened("public-durable", "Durable original", DURABLE);
    let original = public.id("--role button --name 'Durable original'");
    public.does(
        "click --role button --name 'Add sibling' --exact",
        "click: dispatched",
    );
    public.does(
        "wait --role button --name 'New sibling' --exact",
        "waitFor: verified",
    );
    assert_eq!(
        public.id("--role button --name 'Durable original'"),
        original
    );
    assert_ne!(public.id("--role button --name 'New sibling'"), original);
    public.does(&format!("click {original}"), "click: dispatched");
    public.does("wait --text 'Durable original'", "waitFor: verified");
    public.app.wait_element("AXButton", "Pressed original");
    public.refused(
        "click 999",
        "element 999 is not in the page; take a new snapshot",
    );
}

const UPLOADS: &str = r#"<title>Uploads</title>
<label>Files <input type=file id=files multiple></label>
<div role=region aria-label="Drop zone" id=zone style="width:200px;height:80px;background:#ccc">zone</div>
<button id=choose>Choose a picture</button><button id=reset>Reset picture</button>
<input type=file id=picture hidden>
<p id=out>Selected files: none</p><p id=dropped></p><p id=picked>Picked files: none</p><script>
const names = list => [...list].map(file => file.name).join(', ') || 'none';
files.onchange = () => out.textContent = 'Selected files: ' + names(files.files);
zone.ondragover = event => event.preventDefault();
zone.ondrop = event => { event.preventDefault(); dropped.textContent = 'Dropped files: ' + names(event.dataTransfer.files); };
choose.onclick = () => picture.click();
picture.onchange = () => picked.textContent = 'Picked files: ' + names(picture.files);
reset.onclick = () => { picture.value = ''; picked.textContent = 'Picked files: none'; };
</script>"#;

#[test]
fn an_agent_uploads_by_field_drop_and_chooser_and_is_told_why_a_file_is_refused() {
    let mut public = opened("public-uploads", "Drop zone", UPLOADS);
    let project = public.app.project();
    for (file, text) in [("first.txt", "one"), ("second.txt", "two")] {
        fs::write(project.join(file), text).unwrap();
    }
    fs::write(project.join("dropped.txt"), "drop me").unwrap();
    fs::write(project.join("picture.png"), "picture").unwrap();
    fs::write(public.app.fixture.root().join("outside.txt"), "private").unwrap();

    let outside = public.app.fixture.root().join("outside.txt");
    public.refused(
        &format!("upload --name Files --exact '{}'", outside.display()),
        "outside.txt is outside the files this workspace can read",
    );
    public.says("Selected files: none");
    public.does(
        "upload --name Files --exact first.txt second.txt",
        "upload: verified",
    );
    public.says("Selected files: first.txt, second.txt");
    public.does(
        "upload --role region --name 'Drop zone' --exact --drop dropped.txt",
        "upload: dispatched",
    );
    public.says("Dropped files: dropped.txt");
    let button = "--role button --name 'Choose a picture' --exact";
    public.does(&format!("upload {button} picture.png"), "upload: verified");
    public.says("Picked files: picture.png");
    public.does(
        "click --role button --name 'Reset picture' --exact",
        "click: dispatched",
    );
    public.says("Picked files: none");
    public.does(&format!("click {button}"), "cate browser upload chooser");
    public.does("upload chooser picture.png", "upload: verified");
    public.says("Picked files: picture.png");
}
