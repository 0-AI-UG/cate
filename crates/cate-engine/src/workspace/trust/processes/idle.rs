//! Idle suspend (legacy `terminalService` `checkIdle`/`resume`): a terminal
//! that no viewer shows and that wrote nothing for two minutes gets SIGSTOP
//! on its process group; a visible viewer, input or turning the
//! `autoSuspendIdleTerminals` setting off sends SIGCONT.

use super::{Entry, TrustedProcessId};
use crate::{TrustError, TrustHandle};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const IDLE_SUSPEND_AFTER: Duration = Duration::from_secs(2 * 60);
const IDLE_CHECK_EVERY: Duration = Duration::from_secs(20);

/// Visible screen viewers per terminal across every client connection, and
/// the terminals Cate stopped.
#[derive(Clone, Default)]
pub(crate) struct Viewers(Arc<Mutex<Shown>>);

#[derive(Default)]
struct Shown {
    visible: BTreeMap<TrustedProcessId, usize>,
    suspended: BTreeSet<TrustedProcessId>,
}

impl Viewers {
    fn with<T>(&self, f: impl FnOnce(&mut Shown) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn change(&self, id: TrustedProcessId, visible: bool) {
        self.with(|shown| {
            if visible {
                *shown.visible.entry(id).or_default() += 1;
            } else if let Some(count) = shown.visible.get_mut(&id) {
                *count -= 1;
                if *count == 0 {
                    shown.visible.remove(&id);
                }
            }
        });
    }
}

/// One screen view's visibility; it stops counting when dropped.
pub(crate) struct Viewer {
    viewers: Viewers,
    id: TrustedProcessId,
    visible: bool,
}

impl Viewer {
    /// True when the view just became visible.
    pub(crate) fn set_visible(&mut self, visible: bool) -> bool {
        if self.visible == visible {
            return false;
        }
        self.visible = visible;
        self.viewers.change(self.id, visible);
        visible
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if self.visible {
            self.viewers.change(self.id, false);
        }
    }
}

/// When a terminal last wrote output, and whether Cate stopped it.
pub(super) struct Idle {
    last_output: Instant,
    suspended: bool,
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            last_output: Instant::now(),
            suspended: false,
        }
    }
}

impl Idle {
    pub(super) fn output(&mut self) {
        self.last_output = Instant::now();
    }
}

impl Entry {
    /// The process group of a running terminal with a PTY.
    fn idle_group(&self) -> Option<rustix::process::Pid> {
        if self.finished || self.pty.is_none() || self.screen.is_none() {
            return None;
        }
        self.child.as_ref().map(rustix::process::Pid::from_child)
    }

    /// Continue a terminal Cate stopped (input, a viewer, the setting off).
    pub(super) fn resume(&mut self) {
        if !self.idle.suspended {
            return;
        }
        self.idle.suspended = false;
        self.idle.output();
        if let Some(group) = self.idle_group() {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::CONT);
        }
    }

    /// True when this check stopped the terminal.
    fn suspend_when_idle(&mut self, shown: bool, now: Instant) -> bool {
        if self.idle.suspended
            || shown
            || now.saturating_duration_since(self.idle.last_output) < IDLE_SUSPEND_AFTER
        {
            return false;
        }
        self.idle.suspended = self.idle_group().is_some_and(|group| {
            rustix::process::kill_process_group(group, rustix::process::Signal::STOP).is_ok()
        });
        self.idle.suspended
    }
}

impl TrustHandle {
    /// A screen view of terminal `id`, counted while visible.
    pub(crate) fn terminal_viewer(&self, id: TrustedProcessId, visible: bool) -> Viewer {
        let viewers = self.inner.terminal_viewers.clone();
        if visible {
            viewers.change(id, true);
        }
        Viewer {
            viewers,
            id,
            visible,
        }
    }

    /// Continue a terminal Cate stopped, as soon as a viewer shows it.
    pub(crate) async fn resume_terminal(&self, id: TrustedProcessId) -> Result<(), TrustError> {
        if !self
            .inner
            .terminal_viewers
            .with(|shown| shown.suspended.remove(&id))
        {
            return Ok(());
        }
        self.process_work_with_capacity(true, move |_, state| {
            if let Some(entry) = state.processes.entries.get_mut(&id) {
                entry.resume();
            }
        })
        .await
    }

    /// Stop idle hidden terminals while `autoSuspendIdleTerminals` holds;
    /// continue every stopped one when it turns off.
    pub(crate) async fn drive_idle_suspend(&self) -> Result<(), TrustError> {
        let mut settings = self.inner.settings.clone();
        loop {
            self.check_idle(settings.auto_suspend_idle_terminals(), Instant::now())
                .await?;
            tokio::select! {
                () = tokio::time::sleep(IDLE_CHECK_EVERY) => {}
                changed = settings.changed() => {
                    if changed.is_err() {
                        // The settings service stopped with the runtime.
                        std::future::pending::<()>().await;
                    }
                }
            }
        }
    }

    pub(crate) async fn check_idle(&self, enabled: bool, now: Instant) -> Result<(), TrustError> {
        let result = self
            .process_work(move |inner, state| {
                let viewers = &inner.terminal_viewers;
                for (id, entry) in &mut state.processes.entries {
                    if !enabled {
                        entry.resume();
                    } else if entry
                        .suspend_when_idle(viewers.with(|s| s.visible.contains_key(id)), now)
                    {
                        viewers.with(|s| s.suspended.insert(*id));
                    }
                }
                if !enabled {
                    viewers.with(|s| s.suspended.clear());
                }
            })
            .await;
        match result {
            // The worker is busy; the next check comes soon.
            Err(TrustError::Capacity) => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::IDLE_SUSPEND_AFTER;
    use crate::{EngineConfig, TerminalOptions, TerminalPalette, TrustedProcessSpec};
    use cate_foundation::NativePtySize;
    use cate_protocol::trust_rpc::TrustChange;
    use std::{
        collections::BTreeMap,
        path::Path,
        sync::{Arc, atomic::AtomicBool},
        time::{Duration, Instant},
    };

    /// The process state letter `ps` reports (`T` while stopped).
    async fn stopped(pid: u32) -> bool {
        let output = tokio::process::Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim_start()
            .starts_with('T')
    }

    async fn settles(pid: u32, expected: bool) {
        for _ in 0..200 {
            if stopped(pid).await == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("process {pid} did not become stopped={expected}");
    }

    #[test]
    fn hidden_idle_terminals_stop_and_continue_on_view_input_or_setting_off() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                std::fs::create_dir(&root).unwrap();
                let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let owner = Arc::new(config.acquire_local_endpoint().unwrap())
                    .open_trust(crate::workspace::SettingsView::defaults())
                    .await
                    .unwrap();
                let trust = owner.handle();
                trust
                    .change(TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                let process = trust
                    .start_terminal_owned(
                        TrustedProcessSpec {
                            program: "/bin/sleep".into(),
                            args: vec!["60".into()],
                            environment: BTreeMap::new(),
                        },
                        NativePtySize {
                            rows: 24,
                            cols: 80,
                            pixel_width: 0,
                            pixel_height: 0,
                        },
                        TerminalOptions {
                            history_lines: 0,
                            palette: TerminalPalette {
                                ansi: [[0; 3]; 16],
                                foreground: [255; 3],
                                background: [0; 3],
                                cursor: [255; 3],
                            },
                        },
                        Arc::new(AtomicBool::new(true)),
                        None,
                        |result| result,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                let (id, pid) = (process.id(), process.pid());
                let later = Instant::now() + IDLE_SUSPEND_AFTER + Duration::from_secs(30);

                // Recent output, a visible viewer or the setting off keep it running.
                trust.check_idle(true, Instant::now()).await.unwrap();
                let mut viewer = trust.terminal_viewer(id, true);
                let mut other = trust.terminal_viewer(id, false);
                trust.check_idle(true, later).await.unwrap();
                trust.check_idle(false, later).await.unwrap();
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert!(!stopped(pid).await);

                // Hidden and idle: the process group stops.
                assert!(!viewer.set_visible(false));
                trust.check_idle(true, later).await.unwrap();
                settles(pid, true).await;

                // A view becoming visible continues it.
                assert!(other.set_visible(true));
                trust.resume_terminal(id).await.unwrap();
                settles(pid, false).await;

                // Dropping the visible view hides it again; input continues it.
                drop(other);
                trust.check_idle(true, later).await.unwrap();
                settles(pid, true).await;
                trust.write_pty(id, b"x".to_vec()).await.unwrap();
                settles(pid, false).await;

                // Turning the setting off continues a stopped terminal.
                trust.check_idle(true, later).await.unwrap();
                settles(pid, true).await;
                trust.check_idle(false, later).await.unwrap();
                settles(pid, false).await;
                drop(viewer);
                owner.shutdown().await.unwrap();
            });
    }
}
