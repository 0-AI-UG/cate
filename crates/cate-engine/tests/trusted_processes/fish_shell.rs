use super::{
    ScreenPeer, config, create_caller_panels, grant, launch_after_login, login_capture_done,
    login_capture_profile, run, session_catalog,
};
use cate_engine::{LoginCaptureOutcome, LoginCaptureRequest};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
use tokio::time::{sleep, timeout};

/// A stand-in named `fish`, not the real one. It refuses `name=$?`, which
/// fish does not have, and understands `set name $status`.
const STAND_IN: &str = r#"#!/bin/sh
if [ "$1" = '-ilc' ]; then
  case "$2" in *'=$?'*) exit 127;; esac
  . "$HOME/.profile"
  command=$(printf '%s' "$2" | /usr/bin/sed -E 's/set (cate_env_status_[0-9a-f]+) [$]status/\1=$?/')
  exec /bin/sh -c "$command"
fi
exec /bin/sh "$@"
"#;

#[test]
fn fish_as_the_account_shell_gives_terminals_its_login_environment() {
    run(async {
        let (fixture, config) = config();
        let (mut profile, output, count, home) = login_capture_profile(
            &fixture,
            "printf x >> \"$CATE_TEST_LOGIN_COUNT\"\nexport CAPTURED=from-fish PATH=/login/bin\n",
        );
        let shell = fixture.root().join("fish");
        fs::write(&shell, STAND_IN).unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        profile.preferred.as_mut().unwrap().program = shell.clone();
        let runtime = config
            .start_local_terminals_with_shell(profile)
            .await
            .unwrap();
        let sessions = runtime.terminal_sessions().unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        grant(&runtime.trust()).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut ui = ScreenPeer::open(&config, Some(115), false).await;
        create_caller_panels(&mut ui, &epoch, &["fish"]).await;
        let id = session_catalog(&mut ui).await.sessions.remove(0).id;
        let captured = login_capture_done(
            &sessions,
            &LoginCaptureRequest {
                epoch,
                operation: 1,
                environment_program: "/usr/bin/env".into(),
                timeout: Duration::from_secs(5),
            },
        )
        .await;
        assert!(
            matches!(captured.outcome, LoginCaptureOutcome::Captured { .. }),
            "{:?}",
            captured.outcome
        );
        assert_eq!(fs::read_to_string(count).unwrap(), "x");

        launch_after_login(&sessions, id).await;
        let expected = format!(
            "from-fish\n/login/bin\n{}\n{}\nxterm-256color\npresent\nunset\n",
            home.display(),
            shell.display()
        );
        timeout(Duration::from_secs(10), async {
            while fs::read_to_string(&output).unwrap_or_default() != expected {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{:?}", fs::read_to_string(&output)));
        drop(ui);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}
