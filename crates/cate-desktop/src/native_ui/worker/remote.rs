use super::*;
use cate_transport::machine::MachineTarget;
use std::future::Future;

impl Owner {
    pub(super) fn remote_startup<'a>(
        &mut self,
        workspaces: &'a DesktopWorkspaces,
        target: MachineTarget,
    ) -> io::Result<impl Future<Output = io::Result<RemoteMachine>> + use<'a>> {
        let MachineTarget::Ssh(ssh) = &target else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Choose an SSH machine",
            ));
        };
        debug_assert!(self.ssh_scope.is_none());
        let scope = ssh_prompt::Scope::bind(
            &self.ssh_prompt_root,
            self.ssh_helper.clone(),
            self.ssh_launcher.clone(),
            ssh.clone(),
            self.updates.clone(),
        )?;
        let client = scope.client();
        self.ssh_scope = Some(scope);
        Ok(RemoteMachine::prepare(
            workspaces,
            target,
            self.ssh_launcher.clone(),
            self.ssh_releases.clone(),
            client,
        ))
    }

    pub(super) async fn close_ssh_scope(&mut self) {
        if let Some(scope) = self.ssh_scope.take()
            && let Err(error) = scope.close().await
        {
            eprintln!("Closing the SSH prompt scope: {error}");
        }
    }

    pub(super) fn withdraws_open(
        updates: &watch::Sender<Snapshot>,
        request: Option<&Request>,
    ) -> bool {
        match request {
            None | Some(Request::Back) => true,
            Some(Request::CancelSshPrompt(prompt)) => updates
                .borrow()
                .ssh_prompt
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, prompt)),
            _ => false,
        }
    }

    pub(super) async fn await_remote<T>(
        &mut self,
        workspaces: &DesktopWorkspaces,
        operation: impl Future<Output = io::Result<T>>,
    ) -> io::Result<Option<T>> {
        tokio::pin!(operation);
        loop {
            tokio::select! {
                biased;
                _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                incoming = self.incoming.recv() => {
                    if Self::withdraws_open(&self.updates, incoming.as_ref()) {
                        return Ok(None);
                    }
                }
                result = workspaces.host().step() => {
                    result?;
                }
                result = &mut operation => return result.map(Some),
            }
        }
    }

    pub(super) async fn pick_remote(
        &mut self,
        workspaces: &DesktopWorkspaces,
        generation: &mut u64,
    ) -> io::Result<Option<(DesktopWorkspace, RemoteMachine)>> {
        let machines = workspaces.ssh_machines().await?;
        let targets = machines
            .list()
            .await?
            .into_iter()
            .map(|saved| saved.target)
            .collect();
        let mut screen = PickerScreen {
            generation: 0,
            targets,
            listing: None,
            busy: false,
        };
        let mut prepared = None;
        let mut notice = None;
        loop {
            *generation = generation
                .checked_add(1)
                .ok_or_else(|| io::Error::other("SSH picker IDs exhausted"))?;
            screen.generation = *generation;
            screen.busy = false;
            self.show(
                Screen::RemotePicker(Arc::new(screen.clone())),
                notice.take(),
            );
            let action = loop {
                let incoming = tokio::select! {
                    biased;
                    _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                    incoming = self.incoming.recv() => incoming,
                    result = workspaces.host().step() => {
                        result?;
                        continue;
                    }
                };
                match incoming {
                    Some(Request::Picker(id, action)) if screen.accepts(id) => break action,
                    None | Some(Request::Back) => return Ok(None),
                    _ => {}
                }
            };
            screen.busy = true;
            self.show(Screen::RemotePicker(Arc::new(screen.clone())), None);
            match action {
                PickerAction::Connect(target) if screen.listing.is_none() => {
                    let result = match self.remote_startup(workspaces, MachineTarget::Ssh(target)) {
                        Ok(startup) => {
                            self.await_remote(workspaces, async {
                                let remote = startup.await?;
                                let listing = remote.browse(&machines, None).await?;
                                Ok((remote, listing))
                            })
                            .await
                        }
                        Err(error) => Err(error),
                    };
                    match result {
                        Ok(Some((remote, root))) => {
                            screen.listing = Some(Arc::new(root));
                            prepared = Some(remote);
                        }
                        Ok(None) => return Ok(None),
                        Err(error) => {
                            self.close_ssh_scope().await;
                            notice = Some(format!("Could not prepare the SSH machine. {error}"))
                        }
                    }
                }
                PickerAction::Browse(path) => {
                    let Some(remote) = &prepared else { continue };
                    match self
                        .await_remote(workspaces, remote.browse(&machines, Some(&path)))
                        .await
                    {
                        Ok(Some(folder)) => screen.listing = Some(Arc::new(folder)),
                        Ok(None) => return Ok(None),
                        Err(error) => {
                            notice = Some(format!("Could not browse the folder. {error}"))
                        }
                    }
                }
                PickerAction::CreateFolder(name) => {
                    let (Some(remote), Some(parent)) = (&prepared, &screen.listing) else {
                        continue;
                    };
                    match self
                        .await_remote(
                            workspaces,
                            remote.create_folder(&machines, &parent.path, &name),
                        )
                        .await
                    {
                        Ok(Some(folder)) => screen.listing = Some(Arc::new(folder)),
                        Ok(None) => return Ok(None),
                        Err(error) => notice = Some(error.to_string()),
                    }
                }
                PickerAction::Open => {
                    if let (Some(remote), Some(listing)) = (prepared.take(), &screen.listing) {
                        let workspace = DesktopWorkspace::Remote {
                            target: remote.target.clone(),
                            folder: listing.path.clone(),
                        };
                        return Ok(Some((workspace, remote)));
                    }
                }
                _ => {}
            }
        }
    }
}
