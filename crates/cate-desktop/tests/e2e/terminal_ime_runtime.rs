use crate::native_ui::{terminal_keys::TerminalInput, terminal_session::TerminalViews};
use cate_client::{DocumentConnectionState, ReconnectState, TerminalIntentKind, TrustState};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{Batch, ClientId, PanelId};
use cate_protocol::{ClientDeclaration, terminal_screen::Cursor};
use std::{fs, io, path::Path, process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    runtime::{Builder, Runtime},
    time::timeout,
};

pub(super) struct LiveTerminal {
    runtime: Runtime,
    client: LocalReconnectSession,
    views: TerminalViews,
    panel: PanelId,
    child: Child,
}

impl LiveTerminal {
    pub(super) fn start(root: &Path, panel: PanelId, batch: Batch) -> io::Result<Self> {
        let workspace = root.join("p");
        let home = root.join("h");
        fs::create_dir(&workspace)?;
        fs::create_dir(&home)?;
        let data = DataPaths::new(&root.join("d")).map_err(io::Error::other)?;
        let paths = WorkspacePaths::new(&workspace, &data).map_err(io::Error::other)?;
        let engine = std::env::var_os("CATE_TEST_ENGINE")
            .ok_or_else(|| io::Error::other("inject the current IME fixture engine"))?;
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let (client, views, child) = runtime
            .block_on(async {
                timeout(Duration::from_secs(12), async {
                    let child = Command::new(engine)
                        .arg("serve")
                        .arg(&workspace)
                        .arg("--data-root")
                        .arg(&data.root)
                        .args(["--shell", "/bin/sh", "--shell-home"])
                        .arg(home)
                        .args([
                            "--shell-arg",
                            "-c",
                            "--shell-arg",
                            concat!(
                                "/bin/stty -icanon -echo min 1 time 0 || exit 1; ",
                                "printf 'IMEPTYREADY\\n'; ",
                                "received=$(/bin/dd bs=1 count=10 2>/dev/null); ",
                                "if [ \"$received\" = '日本🚀' ]; then printf 'IMEPTYMATCHED\\n'; ",
                                "else printf 'IMEPTYMISMATCH\\n'; fi; IFS= read -r keep",
                            ),
                        ])
                        .env_clear()
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::inherit())
                        .kill_on_drop(true)
                        .spawn()?;
                    let mut client = LocalReconnectSession::new(
                        LocalDocumentSession::new(
                            ClientId::new("ime-probe").map_err(io::Error::other)?,
                        ),
                        paths.socket(),
                        ClientDeclaration { kind: Default::default(),
                            public_key: vec![22],
                            name: "desktop IME fixture".into(),
                            features: vec![],
                        },
                    );
                    client.enable_trust().map_err(io::Error::other)?;
                    while !matches!(client.state(), ReconnectState::Live { .. }) {
                        if client.session().core().state() == DocumentConnectionState::Live
                            && client
                                .session()
                                .trust()
                                .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
                        {
                            client.decide_trust(true).map_err(io::Error::other)?;
                        }
                        client.step().await.map_err(io::Error::other)?;
                    }
                    client.submit(batch).map_err(io::Error::other)?;
                    let mut views = TerminalViews::default();
                    let wanted = std::slice::from_ref(&panel);
                    loop {
                        if let Some(result) = client.take_terminal_action_result()
                            && let Err(failure) = result.result
                        {
                            return Err(io::Error::other(format!(
                                "IME PTY launch failed: {failure:?}"
                            )));
                        }
                        views.reconcile(&mut client, wanted);
                        if let Some(error) = views.auto_start(&mut client, wanted, &[]) {
                            return Err(io::Error::other(error));
                        }
                        if output(&views, &panel).is_some_and(|text| text.contains("IMEPTYREADY")) {
                            return Ok((client, views, child));
                        }
                        client.step().await.map_err(io::Error::other)?;
                    }
                })
                .await
            })
            .map_err(io::Error::other)??;
        Ok(Self {
            runtime,
            client,
            views,
            panel,
            child,
        })
    }

    pub(super) fn pane(&self) -> crate::native_ui::terminal_session::TerminalPane {
        self.views.panes()[&self.panel].clone()
    }

    pub(super) fn confirm(mut self, cursor: Cursor, input: TerminalInput) -> io::Result<()> {
        let wanted = std::slice::from_ref(&self.panel);
        self.views
            .input(&mut self.client, wanted, &self.panel, &cursor, input);
        let result = self.runtime.block_on(async {
            timeout(Duration::from_secs(8), async {
                let mut accepted = false;
                loop {
                    while let Some(reply) = self.client.take_terminal_result() {
                        if reply.kind != TerminalIntentKind::Input {
                            continue;
                        }
                        if accepted
                            || reply.terminal != cursor.terminal
                            || reply.result.is_err()
                            || reply.accepted != 10
                            || reply.uncertain
                        {
                            return Err(io::Error::other(format!(
                                "unexpected IME input receipt: {reply:?}"
                            )));
                        }
                        accepted = true;
                    }
                    self.views.reconcile(&mut self.client, wanted);
                    if let Some(text) = output(&self.views, &self.panel) {
                        if text.contains("IMEPTYMISMATCH") {
                            return Err(io::Error::other(
                                "the PTY received different composition bytes",
                            ));
                        }
                        if accepted && text.contains("IMEPTYMATCHED") {
                            return Ok(());
                        }
                    }
                    self.client.step().await.map_err(io::Error::other)?;
                }
            })
            .await
        });
        self.runtime.block_on(self.child.kill())?;
        result.map_err(io::Error::other)?
    }
}

fn output(views: &TerminalViews, panel: &PanelId) -> Option<String> {
    let pane = views.panes().get(panel).filter(|pane| pane.writable)?;
    let frame = pane.frame.as_ref()?;
    Some(frame.cells.iter().map(|cell| cell.text.as_str()).collect())
}
