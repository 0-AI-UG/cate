use super::super::{Computer, MachineSettings, PowerHandle, PowerOwner};
use super::*;
use cate_model::EpochId;
use cate_protocol::runtime_rpc::{KeepAwake, LidState, PowerChange, PowerSnapshot};
use cate_test_support::TestRun;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tokio::{sync::watch, time::timeout};

fn script(path: &Path, text: &str) {
    fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// A Mac of scripts. The password prompt is a stand-in that answers as the
/// file `answer` says and never runs what it is given.
struct Mac {
    run: TestRun,
    tools: LidTools,
}

impl Mac {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().to_path_buf();
        let at = root.display().to_string();
        fs::create_dir(root.join("markers")).unwrap();
        script(&root.join("ioreg"), r#"echo '"AppleClamshellState" = No'"#);
        script(
            &root.join("pmset"),
            &format!(
                r#"case "$2" in
batt) cat '{at}/battery' 2>/dev/null || printf "Now drawing from 'AC Power'\n 100%%;\n" ;;
*) printf ' SleepDisabled\t\t%s\n' "$(cat '{at}/disabled' 2>/dev/null || echo 0)" ;;
esac"#
            ),
        );
        script(&root.join("ps"), &format!("cat '{at}/keeper' 2>/dev/null"));
        script(
            &root.join("osascript"),
            &format!(
                r#"printf '%s\n--prompt--\n%s\n--end--\n' "$7" "$8" >> '{at}/asked'
case "$(cat '{at}/answer' 2>/dev/null)" in
no) echo 'execution error: User canceled. (-128)' >&2; exit 1 ;;
denied) echo 'execution error: not allowed (-60007)' >&2; exit 1 ;;
wait) while [ ! -f '{at}/go' ]; do /bin/sleep 0.02; done ;;
esac
case "$7" in "/usr/bin/pmset -a disablesleep 0"*) echo 0 > '{at}/disabled' ;; *) echo 1 > '{at}/disabled' ;; esac"#
            ),
        );
        script(&root.join("caffeinate"), "exec /bin/sleep 30");
        let tools = LidTools {
            ioreg: root.join("ioreg"),
            pmset: root.join("pmset"),
            ps: root.join("ps"),
            osascript: root.join("osascript"),
            caffeinate: root.join("caffeinate"),
            markers: root.join("markers"),
        };
        Self { run, tools }
    }

    fn put(&self, file: &str, text: &str) {
        fs::write(self.run.root().join(file), text).unwrap();
    }

    fn asked(&self) -> String {
        fs::read_to_string(self.run.root().join("asked")).unwrap_or_default()
    }

    async fn owner(&self) -> (PowerOwner, watch::Sender<bool>) {
        let (demand, demanded) = watch::channel(false);
        let epoch = EpochId::new("lid-test").unwrap();
        let settings = MachineSettings::open(self.run.root(), epoch.clone())
            .await
            .unwrap();
        let computer = Computer {
            program: Some(self.tools.caffeinate.clone()),
            settings: Some(settings),
            lid: Some(self.tools.clone()),
        };
        (PowerOwner::start(epoch, demanded, computer), demand)
    }
}

async fn until(handle: &PowerHandle, ready: impl Fn(&PowerSnapshot) -> bool) -> PowerSnapshot {
    let mut state = handle.subscribe();
    timeout(Duration::from_secs(10), state.wait_for(|now| ready(now)))
        .await
        .unwrap_or_else(|_| panic!("power state deadline at {:?}", handle.subscribe().borrow()))
        .unwrap()
        .clone()
}

async fn lid(handle: &PowerHandle, on: bool) -> PowerSnapshot {
    handle.ask(super::super::Wanted::Lid(on)).await.unwrap()
}

async fn awake(handle: &PowerHandle, mode: KeepAwake) -> PowerSnapshot {
    let now = handle.subscribe().borrow().clone();
    let change = PowerChange {
        epoch: now.epoch,
        expected_revision: now.revision,
        mode,
    };
    handle.change(change).await.unwrap()
}

#[tokio::test]
async fn the_lid_is_kept_after_one_prompt_and_let_go_with_the_request() {
    let mac = Mac::new();
    let (owner, _demand) = mac.owner().await;
    let handle = owner.handle();
    until(&handle, |now| now.lid == Some(LidState::Off)).await;
    assert_eq!(lid(&handle, true).await.lid, Some(LidState::Asking));
    let on = until(&handle, |now| now.lid == Some(LidState::On)).await;
    // It started a request of its own.
    assert_eq!(on.mode, KeepAwake::UntilStopped);
    let asked = mac.asked();
    let pid = std::process::id().to_string();
    assert!(asked.contains("cate-lid"), "{asked}");
    assert!(asked.ends_with(
        "--prompt--\nCate wants to keep this Mac running while its lid is closed.\n--end--\n"
    ));
    assert!(
        !asked.contains(&format!("cate-lid {pid} ")),
        "the token, not the runtime, is watched"
    );
    // A timed request goes on with the same keeper.
    let timed = awake(&handle, KeepAwake::Timed { seconds: 60 }).await;
    assert_eq!(timed.lid, Some(LidState::On));
    let off = awake(&handle, KeepAwake::Off).await;
    assert_eq!(off.lid, Some(LidState::Off));
    assert_eq!(mac.asked(), asked, "ending it asks nothing");
    owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_cancelled_prompt_a_refusal_and_turning_it_off_meanwhile_leave_it_off() {
    let mac = Mac::new();
    mac.put("answer", "no");
    let (owner, _demand) = mac.owner().await;
    let handle = owner.handle();
    until(&handle, |now| now.lid == Some(LidState::Off)).await;
    lid(&handle, true).await;
    let said_no = until(&handle, |now| now.lid == Some(LidState::Off)).await;
    assert_eq!((said_no.lid_refusal, said_no.mode), (None, KeepAwake::Off));

    mac.put("answer", "denied");
    lid(&handle, true).await;
    let denied = until(&handle, |now| now.lid_refusal.is_some()).await;
    assert_eq!(denied.lid, Some(LidState::Off));
    assert!(denied.lid_refusal.unwrap().contains("administrator"));

    mac.put("answer", "wait");
    lid(&handle, true).await;
    assert_eq!(lid(&handle, false).await.lid, Some(LidState::Off));
    mac.put("go", "");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let later = handle.subscribe().borrow().clone();
    assert_eq!(
        (later.lid, later.mode),
        (Some(LidState::Off), KeepAwake::Off)
    );
    owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_low_battery_and_sleep_turned_off_by_hand_are_refused_without_a_prompt() {
    for (file, text, why) in [
        (
            "battery",
            "Now drawing from 'Battery Power'\n 12%; discharging",
            "below 20%",
        ),
        ("disabled", "1", "pmset"),
    ] {
        let mac = Mac::new();
        mac.put(file, text);
        let (owner, _demand) = mac.owner().await;
        let handle = owner.handle();
        until(&handle, |now| now.lid == Some(LidState::Off)).await;
        lid(&handle, true).await;
        let refused = until(&handle, |now| now.lid_refusal.is_some()).await;
        assert!(refused.lid_refusal.unwrap().contains(why));
        assert_eq!(
            (refused.lid, mac.asked()),
            (Some(LidState::Off), String::new())
        );
        owner.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn sleep_a_restart_left_off_is_shown_and_turned_on_with_one_prompt() {
    let mac = Mac::new();
    mac.put("markers/cate-lid.5", "");
    mac.put("disabled", "1");
    let (owner, _demand) = mac.owner().await;
    let handle = owner.handle();
    until(&handle, |now| now.lid == Some(LidState::Left)).await;
    lid(&handle, false).await;
    until(&handle, |now| now.lid == Some(LidState::Off)).await;
    assert!(
        mac.asked()
            .contains("/usr/bin/pmset -a disablesleep 0 && /bin/rm -f /tmp/")
    );
    owner.shutdown().await.unwrap();

    // Another keeper holding it is no leftover.
    mac.put("disabled", "1");
    mac.put("keeper", "sh -c ... cate-lid 1");
    let (owner, _demand) = mac.owner().await;
    until(&owner.handle(), |now| now.lid == Some(LidState::Off)).await;
    owner.shutdown().await.unwrap();
}

#[tokio::test]
async fn keeping_the_screen_on_is_kept_and_followed_by_a_request() {
    let mac = Mac::new();
    let calls = mac.run.root().join("calls");
    script(
        &mac.tools.caffeinate,
        &format!("echo \"$*\" >> '{}'; exec /bin/sleep 30", calls.display()),
    );
    let (owner, _demand) = mac.owner().await;
    let handle = owner.handle();
    let timed = awake(&handle, KeepAwake::Timed { seconds: 600 }).await;
    let written = |count| {
        let calls = calls.clone();
        timeout(Duration::from_secs(5), async move {
            loop {
                let ran = fs::read_to_string(&calls).unwrap_or_default();
                if ran.lines().count() == count {
                    break ran;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
    };
    written(1).await.unwrap();
    let on = handle
        .ask(super::super::Wanted::Screen(true))
        .await
        .unwrap();
    assert!(on.keep_screen_on);
    assert_eq!(
        (on.mode, on.expires_at_ms),
        (timed.mode, timed.expires_at_ms)
    );
    let ran = written(2).await.unwrap();
    assert!(
        ran.lines().nth(1).unwrap().starts_with("-d -i -w "),
        "{ran}"
    );
    owner.shutdown().await.unwrap();
    let (owner, _demand) = mac.owner().await;
    assert!(owner.handle().subscribe().borrow().keep_screen_on);
    owner.shutdown().await.unwrap();
}

#[test]
fn only_the_engine_of_the_accounts_own_data_gets_the_real_tools() {
    let run = TestRun::new().unwrap();
    let home = run.root().join("home");
    let own = home.join(".cate/native");
    let other = run.root().join("fixture");
    assert!(!super::serves_the_account(&own, &home), "nothing is there");
    fs::create_dir_all(&own).unwrap();
    fs::create_dir(&other).unwrap();
    assert!(super::serves_the_account(&own, &home));
    assert!(!super::serves_the_account(&other, &home));
}

/// The real keeper script, over a `pmset` that writes to a file, run by a
/// plain shell of this user.
mod keeper {
    use super::*;
    use cate_test_support::FixtureProcess;

    struct Keeping {
        token: FixtureProcess,
        keeper: FixtureProcess,
    }

    fn machine() -> TestRun {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let at = run.root().display().to_string();
        fs::write(
            run.root().join("battery"),
            "Now drawing from 'AC Power'\n\t9%; charging",
        )
        .unwrap();
        script(
            &run.root().join("pmset"),
            &format!(
                r#"if [ "$1" = -g ]; then cat '{at}/battery'; else echo "$3" > '{at}/disabled'; fi"#
            ),
        );
        run
    }

    fn keep(run: &TestRun) -> Keeping {
        let token =
            FixtureProcess::spawn(std::process::Command::new("/bin/sleep").arg("60")).unwrap();
        let path = format!("{}:/usr/bin:/bin", run.root().display());
        let keeper = FixtureProcess::spawn(
            std::process::Command::new("/bin/sh")
                .args(["-c", KEEPER, "cate-lid", &token.id().to_string()])
                .arg(run.root())
                .arg("0.1")
                .env("PATH", path),
        )
        .unwrap();
        Keeping { token, keeper }
    }

    async fn disabled(run: &TestRun, value: &str) {
        timeout(Duration::from_secs(5), async {
            while !fs::read_to_string(run.root().join("disabled"))
                .is_ok_and(|now| now.trim() == value)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("sleep setting deadline");
    }

    fn markers(run: &TestRun) -> usize {
        fs::read_dir(run.root())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(MARKER)
            })
            .count()
    }

    #[tokio::test]
    async fn it_turns_sleep_on_again_with_its_token_even_past_a_stale_marker() {
        let run = machine();
        fs::write(run.root().join("cate-lid.999999"), "").unwrap();
        let mut a = keep(&run);
        disabled(&run, "1").await;
        a.token.kill().unwrap();
        a.token.wait().await.unwrap();
        a.keeper.wait().await.unwrap();
        disabled(&run, "0").await;
        assert_eq!(markers(&run), 0);
    }

    #[tokio::test]
    async fn the_last_of_two_keepers_turns_sleep_on_again() {
        let run = machine();
        let (mut a, mut b) = (keep(&run), keep(&run));
        timeout(Duration::from_secs(5), async {
            while markers(&run) != 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        disabled(&run, "1").await;
        a.token.kill().unwrap();
        a.token.wait().await.unwrap();
        a.keeper.wait().await.unwrap();
        disabled(&run, "1").await;
        b.token.kill().unwrap();
        b.token.wait().await.unwrap();
        b.keeper.wait().await.unwrap();
        disabled(&run, "0").await;
    }

    #[tokio::test]
    async fn it_ends_on_a_low_battery_and_not_while_charging() {
        let run = machine();
        let mut a = keep(&run);
        disabled(&run, "1").await;
        fs::write(
            run.root().join("battery"),
            "Now drawing from 'Battery Power'\n\t19%; discharging",
        )
        .unwrap();
        a.keeper.wait().await.unwrap();
        a.token.wait().await.unwrap();
        disabled(&run, "0").await;
    }
}
