//! Saved logins in real pages: what is asked after a sign-in and what a login
//! field is offered. Every password here is made up, and the runtime of these
//! tests keeps them in memory.

use super::{PAGE, Pages, Site};
use crate::driver::{App, artifact, public::READER};
use cate_foundation::{
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

impl Pages {
    /// As `open`, with a runtime that keeps saved logins.
    pub(super) fn with_logins(
        name: &'static str,
        pages: &'static [(&'static str, &'static str)],
    ) -> Self {
        Self::with_logins_in(name, pages, |_| ())
    }

    /// `prepare` gets the folder of the test before the app starts.
    fn with_logins_in(
        name: &'static str,
        pages: &'static [(&'static str, &'static str)],
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let reader = READER.replace("{cli}", artifact("CATE_E2E_CLI").to_str().unwrap());
        let mut app = App::launch_program(
            artifact("CATE_E2E_PAGE_APP"),
            name,
            &[],
            Some(&reader),
            &[],
            true,
            |root, serve| {
                prepare(root);
                serve.arg("--browser-passwords-memory");
            },
        );
        app.wait_workspace();
        app.click("AXButton", "Browser");
        app.wait_for("the address field to have the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused)
        });
        let mut pages = Self {
            app,
            site: Site::serve(pages),
            heard: Vec::new(),
            place_of_show: (0.0, 0.0),
        };
        pages.go_to("/");
        pages.picture();
        pages
    }

    /// Forgets what the page has said, so that the next `hear` waits for news.
    pub(super) fn forget(&mut self) {
        self.site.heard();
        self.heard.clear();
    }

    /// Types into the field `name` of the page, whose place it has said.
    fn write(&mut self, at: (f64, f64), name: &str, text: &str) {
        self.forget();
        self.app.press_at(crate::driver::MouseButton::Left, at);
        self.hear(&format!("in {name}"));
        self.app.key("cmd-a");
        self.app.text(text);
        // The keys are on their way; a click now would overtake them.
        self.hear_exactly(&format!("{name}={text}"));
    }

    /// Answers the question to save a login.
    fn answer(&mut self, question: &str, button: &str) {
        self.app.wait_element("AXStaticText", question);
        self.app.click("AXButton", button);
        self.gone("AXStaticText", question);
    }

    /// Clicks the offered login and waits for the offer to go.
    fn choose(&mut self, offered: &str) {
        self.app.click("AXButton", offered);
        self.gone("AXGroup", "Saved passwords");
    }
}

/// A sign-in form that says what it sends off and forgets it. `Show` says what
/// the fields hold. The offer under a field covers nothing the test clicks.
const FORM: &str = "<style>body { margin: 0; font: 16px monospace }
    input, button { display: block; width: 240px; height: 30px; margin-bottom: 150px }</style>
<form id=form><input id=user autocomplete=username><input id=word type=password>
<button id=send>Sign in</button></form><button id=show type=button>Show</button><script>
for (const field of [user, word]) {
    field.addEventListener('focus', () => say('in ' + field.id));
    field.addEventListener('input', () => say(`${field.id}=${field.value}`));
}
form.onsubmit = event => { event.preventDefault(); say(`sent ${user.value} ${word.value}`); form.reset(); };
// A field that shows its text is no password field again at the next press.
addEventListener('pointerdown', event => { if (event.target !== show) word.type = 'password'; }, true);
show.onclick = () => { if (word.value) word.type = 'text'; say(`holds [${user.value}] [${word.value}]`); };
addEventListener('load', () => { for (const name of ['user', 'word', 'send', 'show']) place(name); });
// Nothing of the saved logins is in the page's own world, and events it makes
// up send nothing.
say(`world ${typeof __cateLogin} ${typeof __cateLogins}`);
</script>";

#[test]
fn a_sign_in_asks_to_save_and_the_saved_login_fills_what_the_person_chooses() {
    let mut pages = Pages::with_logins("logins-offered", &[("/", FORM)]);
    pages.hear_exactly("world undefined undefined");
    let (user, word) = (pages.place("user"), pages.place("word"));
    let (send, show) = (pages.place("send"), pages.place("show"));
    let origin = pages.site.url("");
    let offered = format!("ann  {origin}");

    pages.write(user, "user", "ann");
    pages.write(word, "word", "horse-staple");
    pages.app.press_at(crate::driver::MouseButton::Left, send);
    pages.hear_exactly("sent ann horse-staple");
    pages.answer("Save the password for 127.0.0.1 (ann)?", "Save");

    // Nothing is filled before the person chooses it.
    pages.app.press_at(crate::driver::MouseButton::Left, user);
    pages.hear("in user");
    pages.app.wait_element("AXButton", &offered);
    pages.app.press_at(crate::driver::MouseButton::Left, show);
    pages.hear_exactly("holds [] []");
    pages.gone("AXGroup", "Saved passwords");
    pages.app.press_at(crate::driver::MouseButton::Left, user);
    pages.hear("in user");
    pages.choose(&offered);
    pages.app.press_at(crate::driver::MouseButton::Left, show);
    pages.hear_exactly("holds [ann] [horse-staple]");

    // The same login again asks nothing: the offer below comes after any
    // question would have.
    pages.app.press_at(crate::driver::MouseButton::Left, send);
    pages.hear_exactly("sent ann horse-staple");
    pages.app.press_at(crate::driver::MouseButton::Left, word);
    pages.hear("in word");
    pages.app.wait_element("AXButton", &offered);
    assert!(
        pages
            .app
            .find("AXStaticText", "Save the password for 127.0.0.1 (ann)?")
            .is_none()
    );

    pages.app.key("escape");
    pages.gone("AXGroup", "Saved passwords");

    pages.write(user, "user", "ann");
    pages.write(word, "word", "battery-clip");
    pages.app.key("enter");
    pages.hear_exactly("sent ann battery-clip");
    pages.answer("Update the saved password for 127.0.0.1 (ann)?", "Save");
    pages.app.press_at(crate::driver::MouseButton::Left, user);
    pages.hear("in user");
    pages.choose(&offered);
    pages.app.press_at(crate::driver::MouseButton::Left, show);
    pages.hear_exactly("holds [ann] [battery-clip]");

    pages.write(user, "user", "bob");
    pages.write(word, "word", "paper-clip");
    pages.app.key("enter");
    pages.hear_exactly("sent bob paper-clip");
    pages.answer(
        "Save the password for 127.0.0.1 (bob)?",
        "Never for this site",
    );
    pages.write(user, "user", "cy");
    pages.write(word, "word", "paper-clip");
    pages.app.key("enter");
    pages.hear_exactly("sent cy paper-clip");
    pages.app.press_at(crate::driver::MouseButton::Left, user);
    pages.hear("in user");
    pages.app.wait_element("AXButton", &offered);
    assert!(
        pages
            .app
            .find("AXStaticText", "Save the password for 127.0.0.1 (cy)?")
            .is_none()
    );
    assert!(pages.app.find(PAGE.0, PAGE.1).is_some());
}

/// The page holds a sign-in of its own and, below it, the same from another
/// site.
const OUTER: &str = "<style>body { margin: 0; font: 16px monospace }
    input { display: block; width: 240px; height: 30px } iframe { position: absolute; left: 0; top: 200px;
    width: 400px; height: 140px; border: 0 }</style>
<input id=own autocomplete=username><input type=password><iframe id=inner></iframe><script>
own.onfocus = () => say('in own');
inner.src = `http://localhost:${location.port}/inner`;
addEventListener('load', () => { place('own'); place('inner'); });
</script>";

/// Its button, then its two fields, so that the middle of the frame is the
/// password field.
const INNER: &str = "<style>body { margin: 0 }
    input, button { display: block; width: 400px; height: 40px; margin: 0 }</style>
<form id=form><input id=user autocomplete=username><input id=word type=password>
<button id=send>Sign in</button></form><script>
for (const field of [user, word]) {
    field.addEventListener('focus', () => say('in ' + field.id));
    field.addEventListener('input', () => say(`${field.id}=${field.value}`));
}
word.addEventListener('input', () => say(`has [${user.value}] [${word.value}]`));
form.onsubmit = event => { event.preventDefault(); say(`sent ${user.value} ${word.value}`); form.reset(); };
say('ready');
</script>";

#[test]
fn a_frame_of_another_site_is_offered_only_its_own_logins() {
    let mut pages = Pages::with_logins("logins-frames", &[("/", OUTER), ("/inner", INNER)]);
    pages.hear_exactly("ready");
    let own = pages.place("own");
    // The frame is 400 by 140 CSS pixels with rows of 40.
    let middle = pages.place("inner");
    let row = |number: f64| (middle.0, middle.1 + number * 40.0 - 50.0);
    let (user, word, send) = (row(0.0), row(1.0), row(2.0));
    let other = pages.site.url("").replace("127.0.0.1", "localhost");
    let offered = format!("ann  {other}");

    pages.write(user, "user", "ann");
    pages.write(word, "word", "horse-staple");
    pages.hear("has [ann] [horse-staple]");
    pages.app.press_at(crate::driver::MouseButton::Left, send);
    pages.hear_exactly("sent ann horse-staple");
    pages.answer("Save the password for localhost (ann)?", "Save");

    // The page around it gets nothing of the frame's.
    pages.app.press_at(crate::driver::MouseButton::Left, own);
    pages.hear("in own");
    pages.app.press_at(crate::driver::MouseButton::Left, user);
    pages.hear("in user");
    pages.choose(&offered);
    pages.hear_exactly("has [ann] [horse-staple]");
    pages.app.press_at(crate::driver::MouseButton::Left, own);
    pages.hear("in own");
    pages.gone("AXGroup", "Saved passwords");
}

/// A Chrome folder made up in the home of the test, with one saved login. Its
/// password, `from-chrome`, is encrypted as Chrome does it, with the key that
/// the file beside it gives in place of the Keychain.
fn made_up_chrome(root: &Path) {
    let chrome = root.join("home/Library/Application Support/Google/Chrome");
    fs::create_dir_all(chrome.join("Default")).unwrap();
    fs::write(chrome.join("Safe Storage secret"), "made-up").unwrap();
    let database = rusqlite::Connection::open(chrome.join("Default/Login Data")).unwrap();
    database
        .execute_batch(
            "CREATE TABLE logins (origin_url TEXT, username_element TEXT, username_value TEXT,
                password_element TEXT, password_value BLOB, blacklisted_by_user INTEGER);
             INSERT INTO logins VALUES ('https://chrome.test/', 'user', 'dee', 'word',
                x'7631308cd27f3323ff2d41e5ba2486ee58fc6e', 0);",
        )
        .unwrap();
}

impl Pages {
    /// Types into the field `name` of the form that adds a login.
    fn fill_in(&mut self, name: &str, text: &str) {
        let field = self.app.wait_element("AXGroup", name);
        let at = (field.center().0, field.y + field.height - 8.0);
        self.app.press_at(crate::driver::MouseButton::Left, at);
        self.app.key("cmd-a");
        self.app.text(text);
    }

    fn says(&mut self, message: &str) {
        self.app.wait_element("AXStaticText", message);
    }
}

#[test]
fn logins_are_added_changed_removed_and_imported_in_the_passwords_tab() {
    let mut pages = Pages::with_logins_in("logins-settings", &[("/", FORM)], made_up_chrome);
    pages.hear_exactly("world undefined undefined");
    let origin = pages.site.url("");
    pages.app.click("AXButton", "Browser menu");
    pages.app.click("AXMenuItem", "Passwords and autofill");

    pages.app.click("AXButton", "Add password");
    pages.fill_in("Website", &format!("{origin}/login"));
    pages.fill_in("Username", "ann");
    pages.fill_in("Password", "horse-staple");
    pages.app.click("AXButton", "Save");
    pages.says("Password saved.");
    pages
        .app
        .wait_element("AXGroup", &format!("Saved login ann {origin}"));

    pages.app.click("AXButton", "Edit");
    pages.fill_in("Username", "eve");
    pages.fill_in("Password", "battery-clip");
    pages.app.click("AXButton", "Save");
    pages.says("Saved password updated.");
    pages
        .app
        .wait_element("AXGroup", &format!("Saved login eve {origin}"));
    pages.gone("AXGroup", &format!("Saved login ann {origin}"));

    // What was typed here is what the page is filled with.
    pages.app.click("AXButton", "127.0.0.1");
    pages.picture();
    let (user, show) = (pages.place("user"), pages.place("show"));
    pages.app.press_at(crate::driver::MouseButton::Left, user);
    pages.choose(&format!("eve  {origin}"));
    pages.app.press_at(crate::driver::MouseButton::Left, show);
    pages.hear_exactly("holds [eve] [battery-clip]");

    pages.app.click("AXButton", "Passwords");
    pages.app.click("AXButton", "Delete");
    pages.gone("AXGroup", &format!("Saved login eve {origin}"));

    pages.app.click("AXButton", "Import from Chrome (Default)");
    pages.says("Imported 1 password.");
    pages
        .app
        .wait_element("AXGroup", "Saved login dee https://chrome.test");

    let export = pages.app.project().join("export.csv");
    fs::write(
        &export,
        "name,url,username,password\na,https://export.test/in,fay,plain-words\n",
    )
    .unwrap();
    pages.app.click("AXButton", "Choose Chrome export…");
    pages.app.answer_panel("open panel Import", &[&export]);
    pages.says("Imported 1 password. Delete the plaintext export file when you no longer need it.");
    pages
        .app
        .wait_element("AXGroup", "Saved login fay https://export.test");

    pages.app.click("AXButton", "Delete all");
    pages.app.wait_element(
        "AXStaticText",
        "Remove all passwords saved in this workspace?",
    );
    pages.app.click("AXButton", "Remove all");
    pages.says("Saved passwords removed.");
    pages.gone("AXGroup", "Saved login dee https://chrome.test");
    pages.says("No saved passwords.");
}

/// Lets agents use saved passwords, which the person has to switch on.
fn passwords_for_agents(root: &Path) {
    let paths = WorkspacePaths::new(&root.join("project"), &DataPaths::new(root).unwrap()).unwrap();
    prepare_private_directory(paths.directory()).unwrap();
    let settings = paths.directory().join("workspace-settings.json");
    fs::write(&settings, r#"{"cliBrowserPasswordsEnabled":true}"#).unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
}

impl Pages {
    /// What a terminal behind the page prints for `cate browser` with these
    /// words.
    fn cate(&mut self, words: &str) -> String {
        let home = self.app.fixture.root().join("home");
        let script = format!("\"$CATE\" browser {words} 2>&1\necho \"exit $?\"\n");
        fs::write(home.join("asked"), script).unwrap();
        fs::rename(home.join("asked"), home.join("look")).unwrap();
        self.app.wait_for("the terminal to have run it", |_| {
            (!home.join("look").exists()).then_some(())
        });
        fs::read_to_string(home.join("seen")).unwrap_or_default()
    }

    fn agent_is_told(&mut self, words: &str, part: &str) {
        let said = self.cate(words);
        assert!(said.contains(part), "cate browser {words}: {said}");
    }

    /// What the two fields of the form hold.
    fn holds(&mut self) -> (String, String) {
        self.forget();
        let show = self.place_of_show;
        self.app.press_at(crate::driver::MouseButton::Left, show);
        let said = self.hear("holds [");
        let (user, word) = said["holds [".len()..].split_once("] [").unwrap();
        (user.to_owned(), word.trim_end_matches(']').to_owned())
    }
}

#[test]
fn an_agent_signs_up_and_in_without_ever_seeing_the_password() {
    let mut pages = Pages::with_logins_in("logins-agent", &[("/", FORM)], passwords_for_agents);
    pages.hear_exactly("world undefined undefined");
    pages.place_of_show = pages.place("show");
    // The shell starts once its terminal is drawn.
    pages.app.key("cmd-t");
    pages.app.click("AXRadioButton", "Terminal 1");
    let reads = pages.app.fixture.root().join("home/reads");
    pages
        .app
        .wait_for("the terminal's shell", |_| reads.exists().then_some(()));
    pages.app.click("AXRadioButton", "Browser");
    pages.picture();

    pages.agent_is_told("login", "browser-login-no-saved-password");
    pages.agent_is_told(
        "signup --user ann",
        "Filled a password into the password field",
    );
    let (_, made) = pages.holds();
    assert_eq!(made.len(), 20, "a generated password");

    // Nothing the agent reads holds it, even once the field shows its text.
    let shown = pages.cate("snapshot");
    assert!(shown.contains("Sign in"), "{shown}");
    assert!(!shown.contains(&made));

    pages.agent_is_told("signup --user ann", "browser-signup-exists");
    pages.agent_is_told("reload", "exit 0");
    pages.hear("world");
    pages.place_of_show = pages.place("show");
    assert_eq!(pages.holds(), (String::new(), String::new()));
    pages.agent_is_told(
        "login",
        "Filled the saved login for ann; the password is hidden.",
    );
    assert_eq!(pages.holds(), ("ann".to_owned(), made.clone()));

    pages.agent_is_told("reload", "exit 0");
    pages.hear("world");
    pages.place_of_show = pages.place("show");
    pages.agent_is_told(
        "signup --user bob --password paper-clip",
        "Filled a password into the password field",
    );
    let said = pages.cate("login");
    assert!(
        said.contains("browser-login-ambiguous") && said.contains("ann, bob"),
        "{said}"
    );
    assert!(!said.contains(&made) && !said.contains("paper-clip"));
    pages.agent_is_told("login --user zed", "browser-login-no-such-user");
    pages.agent_is_told("login --user bob", "Filled the saved login for bob");
    assert_eq!(pages.holds(), ("bob".to_owned(), "paper-clip".to_owned()));
}

/// Looks for passkeys, and asks for one in every way when pressed, with no time
/// limit of its own.
const PASSKEYS: &str = "<button id=ask>Ask</button><script>
const challenge = new Uint8Array(32);
const asked = (name, request) => request.then(() => say(name + ' answered'), e => say(`${name} ${e.name}`));
ask.onclick = () => {
    asked('get', navigator.credentials.get({ publicKey: { challenge } }));
    asked('create', navigator.credentials.create({ publicKey: { challenge, rp: { name: 'x' },
        user: { id: challenge, name: 'ann', displayName: 'Ann' },
        pubKeyCredParams: [{ type: 'public-key', alg: -7 }] } }));
};
say('passkeys ' + typeof PublicKeyCredential);
addEventListener('load', () => place('ask'));
</script>";

#[test]
fn a_page_finds_no_passkeys_and_one_that_asks_anyway_is_refused_at_once() {
    let mut pages = Pages::open("page-passkeys", &[("/", PASSKEYS)]);
    pages.hear_exactly("passkeys undefined");
    pages.click("ask");
    pages.hear_exactly("get NotAllowedError");
    pages.hear_exactly("create NotAllowedError");
}

/// Sends off its login when "Sign in" is clicked, and as `bob` a while after
/// "Later" is, which nobody then touches.
const SENDS: &str = "<style>body { margin: 0; font: 16px monospace }</style>
<form id=form><input id=user autocomplete=username value=ann><input id=word type=password value=one-pass>
<button>Sign in</button></form><button id=later type=button>Later</button><script>
form.onsubmit = event => { event.preventDefault(); say(`sent ${user.value} ${word.value}`); };
later.onclick = () => { say('pressed'); setTimeout(() => {
    user.value = 'bob'; word.value = 'two-pass'; form.requestSubmit(); }, 3000); };
say('ready');
</script>";

#[test]
fn only_a_login_an_agents_input_sends_off_is_saved_without_asking() {
    let mut pages =
        Pages::with_logins_in("logins-agent-input", &[("/", SENDS)], passwords_for_agents);
    pages.hear_exactly("ready");
    // The shell starts once its terminal is drawn.
    pages.app.key("cmd-t");
    pages.app.click("AXRadioButton", "Terminal 1");
    let reads = pages.app.fixture.root().join("home/reads");
    pages
        .app
        .wait_for("the terminal's shell", |_| reads.exists().then_some(()));
    pages.app.click("AXRadioButton", "Browser");
    pages.picture();

    pages.forget();
    pages.agent_is_told("click --role button --name 'Sign in' --exact", "exit 0");
    pages.hear_exactly("sent ann one-pass");
    let mut tries = 0;
    while !pages
        .cate("login --user ann")
        .contains("Filled the saved login for ann")
    {
        tries += 1;
        assert!(tries < 20, "the agent's sign-in was not saved");
    }
    let question = "Save the password for 127.0.0.1 (bob)?";
    assert!(
        pages
            .app
            .find("AXStaticText", "Save the password for 127.0.0.1 (ann)?")
            .is_none()
    );

    // The page sends off a login of its own, after the agent's click and
    // after it has only looked at the page.
    pages.forget();
    pages.agent_is_told("click --role button --name Later --exact", "exit 0");
    pages.agent_is_told("snapshot", "Later");
    pages.hear("sent bob two-pass");
    pages.app.wait_element("AXStaticText", question);
    pages.agent_is_told("login --user bob", "browser-login-no-such-user");
}
