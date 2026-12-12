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
