//! Windows that open the same machine together: one engine transfer, and
//! who waits goes on when the transferring window closes or fails.

use super::{lifecycle_test::fixture_device, *};
use cate_desktop::{MachineInstallProgress, SshAskpass};

/// The "machine" is this one with the fixture root as its home. Each engine
/// transfer waits there for a file that says how it ends.
struct Transfers {
    fixture: RemoteFixture,
    launcher: PathBuf,
}

impl Transfers {
    fn new() -> Self {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let launcher = root.join("ssh");
        let head = root.join("bin/head");
        fs::create_dir(root.join("bin")).unwrap();
        for (path, script) in [
            (
                &launcher,
                r#"#!/bin/sh
for command; do :; done
home=${0%/*}
exec /usr/bin/env -i PATH="$home/bin:/usr/bin:/bin:/usr/sbin:/sbin" HOME="$home" /bin/sh -c "$command"
"#,
            ),
            (
                &head,
                r#"#!/bin/sh
[ "$1" = -c ] || exec /usr/bin/head "$@"
printf 'x' >> "$HOME/transfers"
waiting=0
while [ ! -f "$HOME/go" ] && [ "$waiting" -lt 500 ]; do
    /bin/sleep 0.02
    waiting=$((waiting + 1))
done
[ "$(/bin/cat "$HOME/go")" = send ] && exec /usr/bin/head "$@"
echo 'No space left on the fixture machine' >&2
exit 1
"#,
            ),
        ] {
            fs::write(path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self { fixture, launcher }
    }

    fn root(&self) -> &Path {
        &self.fixture.0
    }

    fn started(&self) -> usize {
        fs::read(self.root().join("transfers")).map_or(0, |marks| marks.len())
    }

    async fn wait_started(&self, count: usize) {
        while self.started() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn finish(&self, how: &str) {
        let pending = self.root().join("go-pending");
        fs::write(&pending, how).unwrap();
        fs::rename(pending, self.root().join("go")).unwrap();
    }

    fn scope(&self, name: &str) -> SshAskpass {
        SshAskpass::bind(
            self.root().join(name),
            std::env::current_exe().unwrap(),
            "fixture".parse().unwrap(),
        )
        .unwrap()
    }

    async fn prepare(
        &self,
        workspaces: &DesktopWorkspaces,
        scope: &SshAskpass,
    ) -> io::Result<RemoteMachine> {
        RemoteMachine::prepare(
            workspaces,
            machine(),
            self.launcher.clone(),
            None,
            scope.client(),
        )
        .await
    }
}

fn machine() -> MachineTarget {
    MachineTarget::Ssh("fixture".parse().unwrap())
}

/// Long enough for a second window's probe to finish and ask for its turn.
const SETTLE: Duration = Duration::from_millis(700);

#[tokio::test]
async fn two_windows_opening_one_machine_send_its_engine_once() {
    tokio::time::timeout(Duration::from_secs(40), async {
        let transfers = Transfers::new();
        let mut device = fixture_device(transfers.root(), transfers.root().join("d")).await;
        let workspaces = device.workspaces();
        let (one, two) = (transfers.scope("a"), transfers.scope("b"));
        let release = async {
            transfers.wait_started(1).await;
            tokio::time::sleep(SETTLE).await;
            assert_eq!(transfers.started(), 1);
            transfers.finish("send");
        };
        let (first, second, ()) = tokio::join!(
            transfers.prepare(workspaces, &one),
            transfers.prepare(workspaces, &two),
            release
        );
        first.unwrap();
        second.unwrap();
        assert_eq!(transfers.started(), 1);
        assert_eq!(
            *workspaces.machine_setup(&machine()).progress().borrow(),
            None
        );
        drop(device.finish_exit().await.unwrap());
    })
    .await
    .expect("shared machine setup deadline");
}

#[tokio::test]
async fn a_waiting_window_sets_the_machine_up_after_the_first_one_closes() {
    tokio::time::timeout(Duration::from_secs(40), async {
        let transfers = Transfers::new();
        let mut device = fixture_device(transfers.root(), transfers.root().join("d")).await;
        let workspaces = device.workspaces();
        let (one, two) = (transfers.scope("a"), transfers.scope("b"));
        let setup = workspaces.machine_setup(&machine());
        let mut progress = setup.progress();
        let mut first = Box::pin(transfers.prepare(workspaces, &one));
        let mut second = Box::pin(transfers.prepare(workspaces, &two));
        tokio::select! {
            _ = &mut first => panic!("the held transfer ended"),
            () = transfers.wait_started(1) => {}
        }
        tokio::select! {
            _ = &mut first => panic!("the held transfer ended"),
            _ = &mut second => panic!("the second window did not wait"),
            () = tokio::time::sleep(SETTLE) => {}
        }
        assert_eq!(transfers.started(), 1);
        assert!(matches!(
            *progress.borrow_and_update(),
            Some(MachineInstallProgress::Upload { .. })
        ));
        drop(first);
        tokio::select! {
            _ = &mut second => panic!("the held transfer ended"),
            () = transfers.wait_started(2) => {}
        }
        transfers.finish("send");
        second.await.unwrap();
        assert_eq!(transfers.started(), 2);
        drop(device.finish_exit().await.unwrap());
    })
    .await
    .expect("machine setup takeover deadline");
}

#[tokio::test]
async fn a_failed_machine_setup_says_why_and_lets_the_next_window_try() {
    tokio::time::timeout(Duration::from_secs(40), async {
        let transfers = Transfers::new();
        let mut device = fixture_device(transfers.root(), transfers.root().join("d")).await;
        let workspaces = device.workspaces();
        let (one, two) = (transfers.scope("a"), transfers.scope("b"));
        let first = async {
            let error = transfers.prepare(workspaces, &one).await.err().unwrap();
            assert_eq!(error.to_string(), "No space left on the fixture machine");
            transfers.finish("send");
        };
        let second = async {
            transfers.wait_started(1).await;
            transfers.prepare(workspaces, &two).await
        };
        let fail = async {
            transfers.wait_started(1).await;
            tokio::time::sleep(SETTLE).await;
            transfers.finish("fail");
        };
        let ((), second, ()) = tokio::join!(first, second, fail);
        // The second transfer may have met the same refusal before it was
        // lifted; it ran either way, and the next try succeeds.
        assert_eq!(transfers.started(), 2);
        if let Err(error) = second {
            assert_eq!(error.to_string(), "No space left on the fixture machine");
            transfers.prepare(workspaces, &two).await.unwrap();
        }
        drop(device.finish_exit().await.unwrap());
    })
    .await
    .expect("failed machine setup deadline");
}
