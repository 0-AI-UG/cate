//! Chromium in the browser host. It owns the main thread; the control stream
//! runs on its own thread and asks it for one thing at a time.
mod control;
mod native;
mod network;
mod page;
mod pdf;
mod slots;

use control::Pages;

use cate_foundation::PrivateFileLock;
use cef::{
    App, BrowserProcessHandler, CommandLine, ImplApp, ImplBrowserProcessHandler, ImplCommandLine,
    ImplTask, Settings, Task, ThreadId, WrapApp, WrapBrowserProcessHandler, WrapTask, args::Args,
    library_loader::LibraryLoader, rc::Rc as _, sys, wrap_app, wrap_browser_process_handler,
    wrap_task,
};
use native::Host;
use std::{
    cell::Cell,
    collections::VecDeque,
    env,
    fs::File,
    io::{self, Write},
    path::PathBuf,
    ptr,
    sync::{Arc, Mutex, OnceLock, PoisonError, mpsc},
    time::Duration,
};

type Job = Box<dyn FnOnce() + Send>;

static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static EVENTS: OnceLock<File> = OnceLock::new();
/// Chromium answers a request of the control stream long before this.
const ANSWER_DEADLINE: Duration = Duration::from_secs(20);

thread_local! {
    static HOST: Cell<Option<Host>> = const { Cell::new(None) };
}

/// The main thread's handle. Only callbacks and jobs of Chromium call this.
fn host() -> Host {
    HOST.get().expect("Chromium calls on the main thread")
}

wrap_task! {
    struct RunJobs {}

    impl Task {
        fn execute(&self) {
            loop {
                let job = JOBS.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
                let Some(job) = job else { return };
                job();
            }
        }
    }
}

wrap_task! {
    struct RunLater {
        job: Arc<Mutex<Option<Job>>>,
    }

    impl Task {
        fn execute(&self) {
            let job = self.job.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(job) = job {
                job();
            }
        }
    }
}

/// Runs `job` on the main thread after this long.
fn post_later(millis: i64, job: impl FnOnce() + Send + 'static) {
    let job: Job = Box::new(job);
    let mut task = RunLater::new(Arc::new(Mutex::new(Some(job))));
    cef::post_delayed_task(ThreadId::UI, Some(&mut task), millis);
}

fn post(job: impl FnOnce() + Send + 'static) {
    JOBS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(Box::new(job));
    cef::post_task(ThreadId::UI, Some(&mut RunJobs::new()));
}

/// Runs `job` on the main thread and waits for what it returns.
fn ask<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    let (sender, answer) = mpsc::sync_channel(1);
    post(move || {
        let _ = sender.send(job());
    });
    answer
        .recv_timeout(ANSWER_DEADLINE)
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Chromium gave no answer"))
}

/// Tells the desktop that this slot has a new picture, and with
/// `PAGE_STATE_NEWS` that more of it is new.
fn announce(slot: u64) {
    if let Some(mut events) = EVENTS.get() {
        let _ = events.write_all(&slot.to_be_bytes());
    }
}

/// Pages get no microphone and no camera. Without this Chromium asks macOS
/// before it asks Cate, and the page never hears an answer.
fn refuse_recording() -> bool {
    use cef::ImplValue as _;
    const BLOCK: i32 = 2;
    ["media_stream_mic", "media_stream_camera"]
        .iter()
        .all(|device| {
            let name = format!("profile.default_content_setting_values.{device}");
            cef::value_create().is_some_and(|mut value| {
                value.set_int(BLOCK);
                network::prefer(&name, &mut value)
            })
        })
}

/// Where the key of the cookies lies: an item of Cate's own in the person's
/// Keychain. Builds nobody signed have none, as macOS would ask the person for
/// each of them. Their cookies last too, with a key everybody knows.
fn keychain() -> Option<[&'static str; 2]> {
    native::signed_by_a_team().then_some(["Cate Browser Safe Storage", "Cate Browser"])
}

/// What would have Chromium ask Google by itself soon after it starts: whether
/// its search has an AI mode, a connection to the search engine ahead of the
/// person, and the time. No other switch stops these.
const ASKS_GOOGLE: [&str; 5] = [
    "AimEnabled",
    "AimServerEligibilityEnabled",
    "AimServerRequestOnStartupEnabled",
    "PreconnectToSearch",
    "NetworkTimeServiceQuerying",
];

/// Adds to the features that are off, as the switch can stand only once.
fn disable_features(command_line: &CommandLine, names: &[&str]) {
    let key = cef::CefString::from("disable-features");
    let mut off = cef::CefString::from(&command_line.switch_value(Some(&key))).to_string();
    for name in names {
        if !off.is_empty() {
            off.push(',');
        }
        off.push_str(name);
    }
    command_line.append_switch_with_value(Some(&key), Some(&off.as_str().into()));
}

wrap_app! {
    struct CateApp {}

    impl App {
        fn on_before_command_line_processing(
            &self,
            process: Option<&cef::CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(command_line) = command_line.filter(|_| {
                process.is_none_or(|process| process.to_string().is_empty())
            }) else {
                return;
            };
            for switch in [
                // A proxy that asks for a login gets it from Cate, not from a
                // window of Chrome.
                "disable-chrome-login-prompt",
                // Cate brings its own updates and asks no service of Google's.
                "disable-background-networking",
                "disable-component-update",
                "disable-domain-reliability",
                "no-first-run",
                // Chrome's own video call service, in a process of its own.
                "disable-component-extensions-with-background-pages",
            ] {
                command_line.append_switch(Some(&switch.into()));
            }
            disable_features(command_line, &ASKS_GOOGLE);
            // Passkeys cannot work here: macOS gives them only to apps Apple
            // entitled, and Chromium's prompts have no window to show in. A
            // page that looks for them finds none.
            command_line.append_switch_with_value(
                Some(&"disable-blink-features".into()),
                Some(&"WebAuth".into()),
            );
            if keychain().is_none() {
                command_line.append_switch(Some(&"use-mock-keychain".into()));
            }
            network::configure(command_line);
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(Started::new())
        }
    }
}

/// Says once whether Chromium can take pages.
static READY: Mutex<Option<mpsc::SyncSender<bool>>> = Mutex::new(None);

wrap_browser_process_handler! {
    struct Started {}

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let ready = network::started() && refuse_recording();
            if let Some(waits) = READY.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ = waits.send(ready);
            }
        }
    }
}

/// What the control thread waits for before it uses pages.
pub(crate) struct Start {
    acquired: mpsc::Sender<(PathBuf, PrivateFileLock)>,
    started: mpsc::Receiver<bool>,
}

impl Start {
    /// Starts Chromium with this profile and keeps its lock until Chromium has
    /// ended.
    pub(crate) fn chromium(
        self,
        profile: PathBuf,
        lock: PrivateFileLock,
        pdf: Option<pdf::Resources>,
    ) -> io::Result<impl crate::Pages> {
        let started = self.acquired.send((profile.clone(), lock)).is_ok()
            && self
                .started
                .recv_timeout(ANSWER_DEADLINE)
                .is_ok_and(|started| started);
        if started {
            Ok(Pages::new(profile, pdf))
        } else {
            Err(io::Error::other("Chromium did not start"))
        }
    }
}

/// Takes the main thread. `control` runs beside it, and Chromium ends when it
/// returns.
pub(crate) fn run(
    events: File,
    direct_network: bool,
    control: impl FnOnce(Start) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    let _ = EVENTS.set(events);
    network::prepare(direct_network)?;
    let library = LibraryLoader::new(&env::current_exe()?, false);
    if !library.load() {
        return Err(io::Error::other("Chromium could not be loaded"));
    }
    cef::api_hash(sys::CEF_API_VERSION_LAST, 0);
    HOST.set(Some(Host::prepare()));

    let (acquired, profile) = mpsc::channel();
    let (sender, started) = mpsc::sync_channel(1);
    let control = std::thread::Builder::new()
        .name("control".into())
        .spawn(move || {
            let result = control(Start { acquired, started });
            // Without a profile Chromium never started and nothing runs this.
            post(page::close_all);
            result
        })?;
    if let Ok((profile, _lock)) = profile.recv() {
        *READY.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
        if initialize(&profile) {
            cef::run_message_loop();
            cef::shutdown();
        } else {
            READY.lock().unwrap_or_else(PoisonError::into_inner).take();
        }
    }
    control
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("the browser control stream failed")))
}

/// What pages are told of the person's languages, as other browsers do: the
/// first one of the Mac, and English for pages that do not have it.
fn languages(first: Option<&str>) -> String {
    let mut told: Vec<&str> = Vec::new();
    let base = first.and_then(|first| first.split('-').next());
    for language in [first, base, Some("en-US"), Some("en")]
        .into_iter()
        .flatten()
    {
        if !told.contains(&language) {
            told.push(language);
        }
    }
    told.join(",")
}

fn initialize(profile: &std::path::Path) -> bool {
    let Some(cache) = profile.join("chromium").to_str().map(cef::CefString::from) else {
        return false;
    };
    // CateBrowser.app, which holds the framework.
    let Some(bundle) = env::current_exe()
        .ok()
        .and_then(|host| host.canonicalize().ok())
        .and_then(|host| host.ancestors().nth(3).map(std::path::Path::to_owned))
    else {
        return false;
    };
    let path = |path: PathBuf| path.to_str().map(cef::CefString::from).unwrap_or_default();
    let [service, account] = keychain().unwrap_or_default().map(cef::CefString::from);
    let settings = Settings {
        accept_language_list: languages(native::language().as_deref()).as_str().into(),
        keychain_service_name: service,
        keychain_account_name: account,
        framework_dir_path: path(
            bundle.join("Contents/Frameworks/Chromium Embedded Framework.framework"),
        ),
        main_bundle_path: path(bundle),
        windowless_rendering_enabled: 1,
        root_cache_path: cache.clone(),
        cache_path: cache,
        // The host's own arguments are no switches of Chromium.
        command_line_args_disabled: 1,
        disable_signal_handlers: 1,
        // Page addresses stay out of the log, which only says why it ended.
        log_severity: cef::LogSeverity::FATAL,
        log_file: path(profile.join("chromium.log")),
        ..Settings::default()
    };
    cef::initialize(
        Some(Args::new().as_main_args()),
        Some(&settings),
        Some(&mut CateApp::new()),
        ptr::null_mut(),
    ) == 1
}

#[cfg(test)]
mod tests {
    #[test]
    fn pages_hear_the_language_of_the_mac_first() {
        for (first, told) in [
            (Some("de-DE"), "de-DE,de,en-US,en"),
            (Some("en-GB"), "en-GB,en,en-US"),
            (Some("en-US"), "en-US,en"),
            (Some("fr"), "fr,en-US,en"),
            (None, "en-US,en"),
        ] {
            assert_eq!(super::languages(first), told);
        }
        assert!(super::native::language().is_some());
    }

    #[test]
    fn a_build_nobody_signed_leaves_the_keychain_alone() {
        assert_eq!(super::keychain(), None);
    }
}
