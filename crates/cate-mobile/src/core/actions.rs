//! What the person changes on a computer: each asks it over a connection of
//! its own, so a slow computer holds up no other call.

use super::computers::{Remote, Update};
use cate_client::{
    StoppingWorkspace, forget_warning, overlap_words, stop_warning, workspace_id_on,
};
use cate_protocol::{
    machine_folders::FolderReply,
    runtime_rpc::{self, KeepAwake, RunningWork},
    workspaces_rpc::{self as rpc, AddOutcome, WorkspaceRefusal},
};
use serde_json::{Value, json};

pub(super) const NOT_CONNECTED: &str = "The computer is not connected.";

pub(super) enum Action {
    Rename {
        workspace: String,
        name: String,
    },
    Remove {
        workspace: String,
    },
    Stop {
        workspace: String,
    },
    Folders {
        path: String,
    },
    AddFolder {
        computer: String,
        root: String,
        /// What runs in each workspace there, by its id on the computer.
        work: Vec<(String, Vec<RunningWork>)>,
    },
    KeepAwake(KeepAwake),
}

/// Runs it and answers `call`. A workspace it ends is closed here too.
pub(super) async fn run(call: u64, remote: Result<Remote, String>, action: Action) {
    let Ok(remote) = remote else { return };
    let updates = remote.updates.clone();
    let mut closes = None;
    let result = match action {
        Action::Rename { workspace, name } => {
            let params = rpc::RenameWorkspace {
                id: workspace,
                name,
            };
            Ok(done(remote.ask::<rpc::Rename>(&params).await))
        }
        Action::Remove { workspace } => {
            let params = rpc::RemoveWorkspace {
                id: cate_client::id_on_computer(&workspace).into(),
                stop: true,
            };
            let removed = remote.ask::<rpc::Remove>(&params).await;
            closes = removed.is_ok().then_some(workspace);
            Ok(done(removed))
        }
        Action::Stop { workspace } => {
            let params = rpc::CloseWorkspace {
                id: cate_client::id_on_computer(&workspace).into(),
            };
            let closed = remote.ask::<rpc::Close>(&params).await;
            closes = closed.is_ok().then_some(workspace);
            Ok(done(closed))
        }
        Action::Folders { path } => {
            let params = rpc::FolderQuery {
                directory: Some(path).filter(|path| !path.is_empty()),
            };
            match remote.ask::<rpc::ListFolders>(&params).await {
                Ok(FolderReply::Listed(listing)) => {
                    Ok(json!({ "path": listing.path, "dirs": listing.folders }))
                }
                Ok(_) => Err("That folder cannot be read.".to_owned()),
                Err(message) => Err(message),
            }
        }
        Action::AddFolder {
            computer,
            root,
            work,
        } => {
            let params = rpc::AddWorkspace { root };
            Ok(match remote.ask::<rpc::Add>(&params).await {
                Ok(outcome) => added(&computer, outcome, &work),
                Err(message) => json!({ "ok": false, "message": message }),
            })
        }
        Action::KeepAwake(mode) => Ok(done(keep_awake(&remote, mode).await)),
    };
    let _ = updates.send(Update::Answer {
        call,
        result,
        closes,
    });
}

/// `MobileActionResult`.
fn done<T>(result: Result<T, String>) -> Value {
    match result {
        Ok(_) => json!({ "ok": true }),
        Err(message) => json!({ "ok": false, "message": message }),
    }
}

/// `MobileAddFolderResult`.
fn added(computer: &str, outcome: AddOutcome, work: &[(String, Vec<RunningWork>)]) -> Value {
    let refusal = match outcome {
        AddOutcome::Added { id } => {
            return json!({ "ok": true, "workspaceId": workspace_id_on(computer, &id) });
        }
        AddOutcome::Refused { refusal } => refusal,
    };
    let message = refusal.to_string();
    let WorkspaceRefusal::Nested { id, root, inside } = refusal else {
        return json!({ "ok": false, "message": message });
    };
    let words = overlap_words(&root, inside);
    let running = work
        .iter()
        .find(|(one, _)| *one == id)
        .map_or(&[][..], |(_, work)| work);
    let (_, ends) = stop_warning(&words.name, running);
    json!({
        "ok": false,
        "message": message,
        "overlap": {
            "workspaceId": workspace_id_on(computer, &id),
            "name": words.name,
            "inside": inside,
            "message": words.title,
            "detail": format!("{} {ends}", words.message),
        },
    })
}

async fn keep_awake(remote: &Remote, mode: KeepAwake) -> Result<(), String> {
    let now = remote.ask::<runtime_rpc::PowerStatus>(&()).await?;
    let change = runtime_rpc::PowerChange {
        epoch: now.epoch,
        expected_revision: now.revision,
        mode,
    };
    remote.ask::<runtime_rpc::SetKeepAwake>(&change).await?;
    Ok(())
}

/// The question before this phone forgets a computer, with the work that ends
/// because this phone leaves what it has open there.
pub(super) async fn warn_before_forgetting(
    call: u64,
    remote: Result<Remote, String>,
    updates: tokio::sync::mpsc::UnboundedSender<Update>,
    name: String,
    open: Vec<(String, String)>,
) {
    let mut stopping = Vec::new();
    let told = remote.is_ok();
    if let Ok(remote) = remote {
        for (id, name) in open {
            let query = rpc::LeaveQuery { id: Some(id) };
            if let Ok(outcome) = remote.ask::<rpc::WhenLeft>(&query).await
                && outcome.stops
                && !outcome.work.is_empty()
            {
                stopping.push(StoppingWorkspace {
                    name,
                    work: outcome.work,
                });
            }
        }
    }
    let (message, mut detail) = forget_warning(&name, true, &stopping);
    if !told {
        detail.push_str(
            "\n\nThe computer is not connected, so it cannot be told: it keeps sending alerts to this phone until you remove the phone there, in its Share dialog.",
        );
    }
    let _ = updates.send(Update::Answer {
        call,
        result: Ok(json!({ "message": message, "detail": detail })),
        closes: None,
    });
}
