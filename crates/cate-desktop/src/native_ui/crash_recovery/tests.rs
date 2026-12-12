use super::*;
use std::{path::PathBuf, process::Stdio};

const CHILD: &str = "CATE_TEST_CRASH_CHILD";

fn window(folder: &str, kept: &[&str]) -> OpenWindow {
    OpenWindow {
        shown: Some(DesktopWorkspace::Local(PathBuf::from(folder))),
        kept: kept
            .iter()
            .map(|folder| DesktopWorkspace::Local(PathBuf::from(folder)))
            .collect(),
        frame: Some([10.0, 20.0, 800.0, 600.0]),
    }
}

fn lines(windows: &[Option<&Reopen>]) -> Vec<u8> {
    let mut output = Vec::new();
    for windows in windows {
        write_line(&mut output, windows).unwrap();
    }
    output
}

#[test]
fn only_a_fault_starts_the_app_again_with_its_last_windows() {
    let first = Reopen::of(vec![window("/w/a", &[])]);
    let last = Reopen::of(vec![
        window("/w/a", &["/w/b"]),
        window("/w/c", &[]),
        OpenWindow::default(),
    ]);
    let mut told = lines(&[Some(&first), Some(&last)]);
    // Quit, Force Quit or a kill: the pipe closes and nothing was reported.
    assert_eq!(crashed_windows(told.as_slice()), None);
    told.push(CRASHED);
    assert_eq!(crashed_windows(told.as_slice()), Some(last.clone()));

    // The fault interrupted a line: the one before counts.
    let mut interrupted = lines(&[Some(&last)]);
    interrupted.extend_from_slice(b"{\"windows\":[");
    interrupted.push(CRASHED);
    assert_eq!(crashed_windows(interrupted.as_slice()), Some(last.clone()));

    // A crash while the app quits, or before it had a window.
    let mut quitting = lines(&[Some(&last), None]);
    quitting.push(CRASHED);
    assert_eq!(crashed_windows(quitting.as_slice()), None);
    assert_eq!(crashed_windows([CRASHED].as_slice()), None);
}

#[test]
fn a_fourth_crash_within_thirty_seconds_asks_first() {
    let mut windows = Reopen::of(vec![window("/w/a", &[])]);
    for crash in [1_000, 2_000, 3_000] {
        windows = after_crash(windows, crash, || panic!("no question yet")).unwrap();
    }
    assert_eq!(after_crash(windows.clone(), 4_000, || false), None);
    let reloaded = after_crash(windows.clone(), 4_000, || true).unwrap();
    assert_eq!(reloaded.windows, windows.windows);
    assert!(reloaded.crashes.is_empty());
    // The first two are long ago.
    let later = after_crash(windows, 32_500, || panic!("no question")).unwrap();
    assert_eq!(later.crashes, [3_000, 32_500]);
}

/// What the child below does: the test binary run again for one fault.
#[test]
fn crash_child() {
    let Ok(fault) = std::env::var(CHILD) else {
        return;
    };
    signals::report_crashes(&io::stdout()).unwrap();
    match fault.as_str() {
        "abort" => std::process::abort(),
        "worker" => {
            let _ = std::thread::spawn(|| {
                let _abort = AbortOnPanic;
                panic!("the device worker failed");
            })
            .join();
        }
        "stack" => {
            #[allow(unconditional_recursion)]
            fn deeper(depth: u64) -> u64 {
                std::hint::black_box(deeper(std::hint::black_box(depth + 1))) + 1
            }
            deeper(0);
        }
        _ => std::thread::sleep(Duration::from_secs(60)),
    }
}

#[test]
fn a_fault_is_reported_and_an_outside_end_is_not() {
    use std::os::unix::process::ExitStatusExt;
    let child = |fault: &str| {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .arg("native_ui::crash_recovery::tests::crash_child")
            .env(CHILD, fault)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    for fault in ["abort", "worker", "stack"] {
        let ended = child(fault).wait_with_output().unwrap();
        assert!(ended.stdout.contains(&CRASHED), "{fault} was not reported");
        assert!(ended.status.signal().is_some(), "{fault} did not end it");
    }
    let mut waiting = child("wait");
    std::thread::sleep(Duration::from_millis(500));
    waiting.kill().unwrap();
    let ended = waiting.wait_with_output().unwrap();
    assert!(!ended.stdout.contains(&CRASHED));
}

/// A started app reads exactly the windows it was started with.
#[test]
fn a_started_app_is_handed_its_windows() {
    use std::os::unix::fs::PermissionsExt;
    let run = cate_test_support::TestRun::new().unwrap();
    let app = run.root().join("app");
    let seen = run.root().join("seen");
    std::fs::write(
        &app,
        format!(
            "#!/bin/sh\necho \"$@\" > '{0}'\ncat >> '{0}'\n",
            seen.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o700)).unwrap();
    let windows = Reopen::of(vec![window("/w/a", &["/w/b"]), OpenWindow::default()]);
    assert!(launch(&app, &windows).unwrap().wait().unwrap().success());
    let seen = std::fs::read_to_string(seen).unwrap();
    let (arguments, line) = seen.split_once('\n').unwrap();
    assert_eq!(arguments, REOPEN);
    assert_eq!(serde_json::from_str::<Reopen>(line).unwrap(), windows);
    assert_eq!(requested(&[]).unwrap(), None);
    assert_eq!(requested(&["--workspace".into()]).unwrap(), None);
}

const SUPERVISED_BY: &str = "CATE_TEST_SUPERVISED_BY";
const CRASHES: &str = "CATE_TEST_CRASHES";
const REPORT: &str = "CATE_TEST_SUPERVISOR_REPORT";

/// The app of the tests below: it ends once its input closes.
#[test]
fn supervised_child() {
    let Some(supervisor) = std::env::var_os(SUPERVISED_BY) else {
        return;
    };
    let windows = Reopen::of(vec![window("/w/a", &[])]);
    let _supervisor = Supervisor::start(
        Path::new(&supervisor),
        OpenWindows::default(),
        Some(&windows),
    )
    .unwrap();
    // What the app starts (engine, terminals, the Browser host) inherits this.
    let inherited = Command::new("/usr/bin/env").output().unwrap().stdout;
    assert!(!String::from_utf8_lossy(&inherited).contains(SUPERVISOR_ENV));
    let _ = io::stdin().read_to_end(&mut Vec::new());
    if std::env::var_os(CRASHES).is_some() {
        std::process::abort();
    }
}

/// The supervisor of the tests below: it goes the way `main` does and
/// reports what `main` would act on.
#[test]
fn supervisor_child() {
    let Some(report) = std::env::var_os(REPORT).map(PathBuf::from) else {
        return;
    };
    if std::env::var_os(SUPERVISOR_ENV).is_none() {
        return;
    }
    std::fs::write(report.with_extension("started"), "started").unwrap();
    let result = match crate::native_ui::run_helper() {
        None => "opens the app",
        Some(status) if status == ExitCode::SUCCESS => "succeeded",
        Some(_) => "failed",
    };
    std::fs::write(report, result).unwrap();
}

fn appears(path: &Path) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match std::fs::read_to_string(path) {
            Ok(text) if !text.is_empty() => return text,
            _ => assert!(
                std::time::Instant::now() < deadline,
                "{} never came",
                path.display()
            ),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn script(path: &Path, lines: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{lines}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// A running app with its supervisor, both real processes.
struct Running {
    app: Child,
    supervisor: rustix::process::Pid,
    /// What the supervisor takes for this executable.
    executable: PathBuf,
    report: PathBuf,
}

impl Running {
    fn start(root: &Path, crashes: bool) -> Self {
        std::fs::create_dir(root).unwrap();
        let tests = std::env::current_exe().unwrap();
        let (executable, report) = (root.join("cate"), root.join("report"));
        std::fs::hard_link(&tests, &executable)
            .or_else(|_| std::fs::copy(&tests, &executable).map(drop))
            .unwrap();
        let (supervisor, pid) = (root.join("supervisor"), root.join("pid"));
        script(
            &supervisor,
            &format!(
                "echo $$ > '{}'\nexport {REPORT}='{}'\nexec '{}' --exact native_ui::crash_recovery::tests::supervisor_child",
                pid.display(),
                report.display(),
                executable.display()
            ),
        );
        let mut app = Command::new(tests);
        app.args([
            "--exact",
            "native_ui::crash_recovery::tests::supervised_child",
        ])
        .env(SUPERVISED_BY, &supervisor)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        if crashes {
            app.env(CRASHES, "1");
        }
        let app = app.spawn().unwrap();
        appears(&report.with_extension("started"));
        Self {
            app,
            supervisor: rustix::process::Pid::from_raw(appears(&pid).trim().parse().unwrap())
                .unwrap(),
            executable,
            report,
        }
    }

    /// Ends the app. What its supervisor did, once that is gone too.
    fn end(mut self) -> (std::process::ExitStatus, String) {
        drop(self.app.stdin.take());
        let status = self.app.wait().unwrap();
        let result = appears(&self.report);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while self.supervises() {
            assert!(
                std::time::Instant::now() < deadline,
                "the supervisor stayed"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        (status, result)
    }

    fn supervises(&self) -> bool {
        rustix::process::test_kill_process(self.supervisor).is_ok()
    }
}

#[test]
fn each_app_has_its_own_supervisor_which_ends_when_the_app_quits() {
    let run = cate_test_support::TestRun::new().unwrap();
    let first = Running::start(&run.root().join("first"), false);
    let second = Running::start(&run.root().join("second"), false);
    assert_ne!(first.supervisor, second.supervisor);

    let (status, result) = first.end();
    assert!(status.success());
    assert_eq!(result, "succeeded");
    assert!(second.supervises() && !second.report.exists());

    let (status, result) = second.end();
    assert!(status.success());
    assert_eq!(result, "succeeded");
}

#[test]
fn a_crashed_app_starts_again_without_its_supervisors_mark() {
    use std::os::unix::process::ExitStatusExt;
    let run = cate_test_support::TestRun::new().unwrap();
    let app = Running::start(&run.root().join("app"), true);
    let seen = run.root().join("seen");
    std::fs::remove_file(&app.executable).unwrap();
    script(
        &app.executable,
        &format!(
            "{{ echo \"$@\"; cat; env; echo complete; }} > '{0}.part'\nmv '{0}.part' '{0}'",
            seen.display()
        ),
    );
    let (status, result) = app.end();
    assert!(status.signal().is_some());
    assert_eq!(result, "succeeded");
    let seen = appears(&seen);
    let mut lines = seen.lines();
    assert_eq!(lines.next(), Some(REOPEN));
    let windows: Reopen = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(windows.windows, [window("/w/a", &[])]);
    assert_eq!(windows.crashes.len(), 1);
    assert!(!seen.contains(SUPERVISOR_ENV) && seen.ends_with("complete\n"));
}

#[test]
fn a_supervisor_that_cannot_start_the_app_ends() {
    let run = cate_test_support::TestRun::new().unwrap();
    let app = Running::start(&run.root().join("app"), true);
    std::fs::remove_file(&app.executable).unwrap();
    assert_eq!(app.end().1, "failed");
}

#[test]
fn a_supervisor_told_nothing_or_garbage_ends() {
    let run = cate_test_support::TestRun::new().unwrap();
    let told: [&[u8]; 4] = [
        b"",
        b"\xff\xfe{]\nnull\n{\"windows\":3}\n",
        b"\x00\x00not a line",
        b"{\"windows\":[",
    ];
    for (index, told) in told.into_iter().enumerate() {
        let report = run.root().join(index.to_string());
        let mut supervisor = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_ui::crash_recovery::tests::supervisor_child",
            ])
            .env(SUPERVISOR_ENV, "1")
            .env(REPORT, &report)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        supervisor.stdin.take().unwrap().write_all(told).unwrap();
        assert_eq!(appears(&report), "succeeded", "told {told:?}");
        assert!(supervisor.wait().unwrap().success());
    }
}
