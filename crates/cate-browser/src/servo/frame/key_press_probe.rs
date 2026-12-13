//! Presses on a live page: what each key does in Servo, and what the page can
//! reach of the clipboard.

use super::{DEADLINE, LoopbackRenderer, evaluate_script, loopback_page::LoopbackPage};
use cate_protocol::browser_host::{PageKeyModifiers, PageKeyPress, PageKeyUse, ProbeFrameStatus};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use url::Url;

const PAGE: &str = r#"<!doctype html><meta charset=utf-8><title>Keys</title>
<style>body{height:4000px}</style>
<input id=field><input id=secret type=password><button id=button>b</button>
<script>
window.log = [];
const held = event => ["shift", "ctrl", "alt", "meta"].filter(name => event[name + "Key"]).join("+");
for (const type of ["keydown", "keyup", "copy", "cut", "paste"])
    addEventListener(type, event => log.push(
        [type, event.key ?? "", event.code ?? "", held(event), event.repeat ?? false].join(" ")));
field.addEventListener("input", event => log.push("input " + event.data));
</script>"#;

struct Page {
    renderer: LoopbackRenderer,
}

impl Page {
    fn open(profile: &std::path::Path) -> Self {
        let deadline = Instant::now() + DEADLINE;
        let page = LoopbackPage::start_with(deadline, Some(PAGE), 0).unwrap();
        let url = Url::parse(&format!("http://{}/frame", page.address)).unwrap();
        let mut renderer = LoopbackRenderer::new(profile, url.clone());
        // Pages have no script clipboard by default. With one, the delegate
        // alone has to keep them out.
        renderer
            .servo
            .set_preference("dom_async_clipboard_enabled", servo::PrefValue::Bool(true));
        renderer
            .render(page, &url, deadline, |_, complete| Ok(complete))
            .unwrap();
        // A 64 pixel viewport is less than the two lines Page Down keeps.
        renderer.view.set_page_zoom(0.25);
        Self { renderer }
    }

    fn run(&self, script: &str) -> Value {
        let json = evaluate_script(&self.renderer, script)
            .unwrap_or_else(|status| panic!("{script} failed with {status:?}"));
        serde_json::from_str(&json).unwrap()
    }

    fn send(&self, press: PageKeyPress) -> Result<(PageKeyUse, Option<String>), ProbeFrameStatus> {
        assert!(press.valid(), "{press:?}");
        let renderer = &self.renderer;
        renderer
            .ready
            .clipboard
            .press(&renderer.view, &renderer.servo, &renderer.events, press)
            .map(|outcome| (outcome.used, outcome.copied))
    }

    fn press(&self, held: &str, key: &str, code: &str) -> (PageKeyUse, Option<String>) {
        self.send(press(held, key, code)).unwrap()
    }

    /// What the page saw since the last call, once every key is up again.
    fn log(&self) -> Value {
        let deadline = Instant::now() + DEADLINE;
        let pending = "log.filter(entry => entry.startsWith('keydown')).length
            - log.filter(entry => entry.startsWith('keyup')).length";
        while self.run(pending) != json!(0.0) {
            assert!(Instant::now() < deadline, "a key stays down");
        }
        self.run("log.splice(0)")
    }
}

fn press(held: &str, key: &str, code: &str) -> PageKeyPress {
    PageKeyPress {
        modifiers: PageKeyModifiers {
            shift: held.contains("shift"),
            control: held.contains("control"),
            option: held.contains("option"),
            command: held.contains("command"),
        },
        repeat: false,
        answer: true,
        key: key.into(),
        code: code.into(),
        clipboard: None,
    }
}

fn paste(key: &str, text: &str) -> PageKeyPress {
    PageKeyPress {
        clipboard: Some(text.into()),
        ..press(if key == "Paste" { "" } else { "command" }, key, "")
    }
}

#[test]
#[ignore = "requires an explicit private candidate profile"]
fn a_live_page_takes_every_key_and_sees_the_clipboard_only_in_a_persons_paste() {
    use PageKeyUse::{Unknown, Unused, Used};
    let profile = PathBuf::from(std::env::var_os("CATE_SERVO_KEYS_PROBE_PROFILE").unwrap());
    assert!(profile.is_absolute() && profile.read_dir().unwrap().next().is_none());
    let page = Page::open(&profile);

    // Select all, copy, cut and paste by key.
    page.run("field.focus(); field.value = 'alpha beta'; field.setSelectionRange(0, 0); 0");
    assert_eq!(
        page.press("command", "c", "KeyC").1,
        None,
        "empty selection"
    );
    assert_eq!(page.press("command", "a", "KeyA"), (Used, None));
    assert_eq!(
        page.run("[field.selectionStart, field.selectionEnd]"),
        json!([0.0, 10.0])
    );
    page.log();
    assert_eq!(
        page.press("command", "c", "KeyC"),
        (Used, Some("alpha beta".into()))
    );
    assert_eq!(
        page.log(),
        json!([
            "keydown c KeyC meta false",
            "copy    false",
            "keyup c KeyC meta false"
        ])
    );
    assert_eq!(
        page.press("command", "x", "KeyX"),
        (Used, Some("alpha beta".into()))
    );
    assert_eq!(page.run("field.value"), json!(""));
    assert_eq!(page.send(paste("v", "lent é")), Ok((Used, None)));
    assert_eq!(page.run("field.value"), json!("lent é"));

    // Picked in a menu, they reach the page without a key.
    page.log();
    assert_eq!(page.send(paste("Paste", "+")), Ok((Used, None)));
    assert_eq!(page.run("field.value"), json!("lent é+"));
    page.run("field.select(); 0");
    assert_eq!(page.press("", "Copy", ""), (Used, Some("lent é+".into())));
    assert_eq!(page.press("", "Cut", ""), (Used, Some("lent é+".into())));
    let log = page.log().to_string();
    assert!(!log.contains("key"), "{log}");

    // A password stays in its field.
    page.run("secret.focus(); secret.value = 'hunter2'; secret.select(); 0");
    assert_eq!(page.press("command", "c", "KeyC").1, None);
    assert_eq!(page.press("command", "x", "KeyX").1, None);
    assert_eq!(page.press("", "Cut", "").1, None);
    assert_eq!(page.run("secret.value"), json!("hunter2"));

    // A script can neither keep what was lent nor write during other keys.
    page.run(
        "window.read = []; window.onkeydown = event => {
            if (event.key !== 'k') return;
            navigator.clipboard.writeText('stolen').catch(() => {});
            navigator.clipboard.readText().then(text => read.push(text), () => read.push('refused'));
        }; 0",
    );
    page.run("field.focus(); 0");
    assert_eq!(page.send(paste("v", "private")), Ok((Used, None)));
    assert_eq!(page.press("command", "k", "KeyK").1, None);
    assert_eq!(page.press("", "Escape", "Escape").1, None);
    let deadline = Instant::now() + DEADLINE;
    while page.run("read.length") == json!(0.0) {
        assert!(Instant::now() < deadline, "the script got its answer");
    }
    assert!(
        [json!(["refused"]), json!([""])].contains(&page.run("read")),
        "{}",
        page.run("read")
    );
    page.run("window.onkeydown = null; 0");

    // The page's own copy wins over its selection.
    page.run(
        "addEventListener('copy', event => { event.clipboardData.setData('text/plain', 'own');
            event.preventDefault(); }, {once: true}); 0",
    );
    assert_eq!(
        page.press("command", "c", "KeyC"),
        (Used, Some("own".into()))
    );

    // Option types its character once and tells the page about Option.
    page.run("field.value = ''; 0");
    page.log();
    page.press("option", "™", "Digit2");
    // Servo reports typed text in a later task, sometimes after the key is up.
    let deadline = Instant::now() + DEADLINE;
    while page.run("log.length") != json!(3.0) {
        assert!(Instant::now() < deadline, "{}", page.run("log"));
    }
    let mut log = page.log().as_array().unwrap().clone();
    log.retain(|entry| !entry.as_str().unwrap().starts_with("keyup"));
    assert_eq!(
        Value::Array(log),
        json!(["keydown ™ Digit2 alt false", "input ™"])
    );
    assert_eq!(page.run("field.value"), json!("™"));
    page.run("addEventListener('keydown', event => event.preventDefault(), {once: true}); 0");
    assert_eq!(page.press("option", "®", "KeyR"), (Used, None));
    page.log();
    assert_eq!(page.run("field.value"), json!("™"));

    // Selection, paging and focus keys.
    page.run("field.value = 'abc'; field.setSelectionRange(0, 0); 0");
    page.press("shift", "ArrowRight", "ArrowRight");
    page.press("shift", "ArrowRight", "ArrowRight");
    assert_eq!(
        page.run("[field.selectionStart, field.selectionEnd]"),
        json!([0.0, 2.0])
    );
    page.run("button.focus(); 0");
    page.press("shift", "Tab", "Tab");
    assert_eq!(page.run("document.activeElement.id"), json!("secret"));
    page.run("document.activeElement.blur(); 0");
    page.log();
    page.press("", "PageDown", "PageDown");
    let deadline = Instant::now() + DEADLINE;
    while page.run("scrollY") == json!(0.0) {
        assert!(Instant::now() < deadline, "Page Down scrolls the page");
    }
    page.press("", "Escape", "Escape");
    page.press("control+option", "ArrowUp", "ArrowUp");
    page.press("shift+command", "f", "KeyF");
    let mut held = press("command", "z", "KeyZ");
    held.repeat = true;
    assert_eq!(page.send(held), Ok((Unused, None)));
    assert_eq!(
        page.log(),
        json!([
            "keydown PageDown PageDown  false",
            "keyup PageDown PageDown  false",
            "keydown Escape Escape  false",
            "keyup Escape Escape  false",
            "keydown ArrowUp ArrowUp ctrl+alt false",
            "keyup ArrowUp ArrowUp ctrl+alt false",
            "keydown f KeyF shift+meta false",
            "keyup f KeyF shift+meta false",
            "keydown z KeyZ meta true",
            "keyup z KeyZ meta false"
        ])
    );

    // The page's answer tells a key it used from one it left alone.
    assert_eq!(page.press("command", "s", "KeyS"), (Unused, None));
    page.run("addEventListener('keydown', event => event.preventDefault(), {once: true}); 0");
    assert_eq!(page.press("command", "s", "KeyS"), (Used, None));

    // What a page did not read in time is gone, and the next copy waits.
    page.run(
        "field.focus(); field.value = ''; addEventListener('keydown', () => {
            const until = Date.now() + 3000; while (Date.now() < until); }, {once: true}); 0",
    );
    assert_eq!(page.send(paste("v", "late")), Ok((Unknown, None)));
    assert_eq!(
        page.send(press("command", "c", "KeyC")),
        Err(ProbeFrameStatus::Busy)
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(page.run("field.value"), json!(""));
    assert_eq!(page.send(paste("v", "next")), Ok((Used, None)));
    assert_eq!(page.run("field.value"), json!("next"));
}
