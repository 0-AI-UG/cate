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
        self.does(&format!("wait --text '{what}'"), "accepted");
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
    public.does("screenshot", "cate-screenshots");
    public.does("console", "hello from the console");
    public.does("network", "/data");

    // Acting.
    public.does("click --role button --name 'Press me'", "accepted");
    public.says("pressed");
    public.does(
        "click --role button --name 'Press me' --count 2",
        "accepted",
    );
    public.says("twice");
    public.does(
        "click --role button --name 'Press me' --button right",
        "accepted",
    );
    public.says("context");
    public.does(
        "click --role button --name 'Press me' --button middle",
        "accepted",
    );
    public.says("middle");
    public.does("hover --role button --name 'Press me'", "accepted");
    public.says("hovered");
    public.does("fill --role textbox --name Name ada", "accepted");
    public.says("name is ada");
    public.does("type ' l'", "accepted");
    public.says("name is ada l");
    public.does("press Escape", "accepted");
    public.says("key Escape");
    public.does("check --role checkbox --name Agree", "accepted");
    public.says("agreed true");
    public.does("select --role combobox --name Color blue", "");
    public.says("color is blue");
    public.does("drag '[10,30]' '[300,30]'", "accepted");
    public.says("dragged");
    let button = public.id("--role button --name Ask");
    public.does(&format!("select-text {button} Ask"), "");
    public.does(&format!("click {button}"), "dialog");
    public.does("dialog accept", "Accepted");
    public.says("answered true");
    public.does("upload --role button --name Pick up.txt", "accepted");
    public.says("got up.txt");
    public.does("scroll down", "accepted");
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
    public.does("wait --url '**/next'", "accepted");
    public.does("wait --text 'The next page'", "accepted");
    public.does("back", "accepted");
    public.does("wait --url 'http://agent.example/'", "accepted");
    public.does("forward", "accepted");
    public.does("wait --url '*/next'", "accepted");
    public.does("reload", "accepted");
    public.does("tab new http://agent.example/", "t2");
    public.does("tab list", "*t2");
    public.does("tab select t1", "t1");
    public.does("tab list", "*t1");
    public.does("tab close t2", "closed");
    let left = public.does("tab list", "*t1");
    assert!(!left.contains("t2"), "{left}");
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
    public.does("click --role button --name 'Press me'", "accepted");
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
    public.does("click --role button --name 'Press me'", "accepted");
    public.app.wait_element("AXImage", "Agent pointer");
}
