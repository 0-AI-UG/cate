//! Worktree lifecycle from the canvas Worktrees menu, ported from the
//! legacy `parallelWork` flows: create a worktree from the primary
//! checkout's HEAD, update a linked worktree from the primary branch, and
//! merge or discard one after a confirmation. Merge and discard first read
//! the exact branches and checkout observations the runtime will check, and
//! the confirmation carries them, so the runtime refuses the request if
//! either side moved in between. Discard refuses while panels are bound to
//! the checkout, since the runtime only archives an unbound, clean one.
//! The view asks; this session calls the runtime and keeps the busy row,
//! the confirmation and the last error.

use super::{repository::attached_branch, terminal_file_link::worktree_selection};
use cate_desktop::{DocumentTransportError, LocalReconnectSession};
use cate_model::{Document, WorktreeId, WorktreeStatus};
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        Branch, BranchInventory, CreateWorktreeRequest, LinkedCheckout, MergeWorktreeRequest,
        RemoveWorktreeRequest, UpdateWorktreeOutcome, UpdateWorktreeRequest, WorktreeInventory,
        WorktreeRepositorySelection,
    },
};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// What the Worktrees menu asks of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WorktreeIntent {
    /// A new worktree named after `name`, from the primary checkout's HEAD.
    Create {
        name: String,
    },
    /// Bring the primary branch into worktree `id`; conflicts stay there.
    Update(WorktreeId),
    PrepareMerge(WorktreeId),
    PrepareDiscard(Vec<WorktreeId>),
    Confirm(Arc<WorktreeConfirmation>),
    Cancel(Arc<WorktreeConfirmation>),
    DismissError,
}

/// The row a slow operation runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WorktreeBusy {
    Creating,
    Worktree(WorktreeId),
}

/// What the menu shows of the session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct WorktreeLifecycleScreen {
    pub busy: Option<WorktreeBusy>,
    pub error: Option<String>,
    pub confirmation: Option<Arc<WorktreeConfirmation>>,
}

/// A prepared merge or discard waiting for the person's answer.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct WorktreeConfirmation {
    pub message: String,
    pub detail: String,
    /// The confirm button's label.
    pub confirm: &'static str,
    action: Confirmed,
}

#[derive(Debug, PartialEq, Eq)]
enum Confirmed {
    Merge {
        id: WorktreeId,
        request: MergeWorktreeRequest,
    },
    Discard(Vec<Discard>),
}

#[derive(Debug, PartialEq, Eq)]
struct Discard {
    id: WorktreeId,
    label: String,
    request: RemoveWorktreeRequest,
}

#[derive(Debug)]
enum Job {
    Create { name: String },
    Update(WorktreeId),
    PrepareMerge(WorktreeId),
    PrepareDiscard(Vec<WorktreeId>),
    Apply(Arc<WorktreeConfirmation>),
}

#[derive(Default)]
pub(super) struct WorktreeLifecycle {
    screen: WorktreeLifecycleScreen,
    job: Option<Job>,
}

/// A managed checkout name for `raw` (legacy `toBranchName`, within the
/// runtime's rule): lowercase ASCII letters, digits, `-` and `_`, other
/// characters as single dashes, starting with a letter or digit, at most
/// 64 bytes.
pub(super) fn checkout_name(raw: &str) -> Option<String> {
    let mut name = String::new();
    for character in raw.trim().chars() {
        let character = character.to_ascii_lowercase();
        if character.is_ascii_alphanumeric() || character == '_' {
            name.push(character);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_start_matches(['-', '_']);
    let mut name: String = name.chars().take(64).collect();
    while name.ends_with('-') {
        name.pop();
    }
    (!name.is_empty()).then_some(name)
}

/// The short name of a full branch ref (`refs/heads/main` is `main`).
fn short_branch(branch: &Branch) -> String {
    let name = match &branch.name {
        FilePath::Utf8(name) => name.as_str(),
        _ => return "the branch".into(),
    };
    name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
}

fn worktree_label(document: &Document, id: &WorktreeId) -> String {
    document.worktrees.get(id).map_or_else(
        || id.as_str().to_owned(),
        |worktree| {
            worktree
                .label
                .clone()
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| {
                    worktree
                        .path
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or(&worktree.path)
                        .to_owned()
                })
        },
    )
}

/// The panels bound to worktree `id`.
fn bound_panels(document: &Document, id: &WorktreeId) -> usize {
    document
        .panels
        .values()
        .filter(|panel| panel.worktree.as_ref() == Some(id))
        .count()
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The merge of worktree `id`'s attached branch into the primary's, as
/// observed in both inventories.
fn merge_confirmation(
    document: &Document,
    id: &WorktreeId,
    checkout: WorktreeRepositorySelection,
    primary: &BranchInventory,
    linked: &BranchInventory,
) -> Result<WorktreeConfirmation, String> {
    let (Some(destination), Some(source)) = (attached_branch(primary), attached_branch(linked))
    else {
        return Err(
            "Could not resolve the base branch. Both checkouts must be on a branch.".into(),
        );
    };
    let request = MergeWorktreeRequest {
        source_checkout: checkout,
        source: source.clone(),
        destination: destination.clone(),
    };
    if !request.valid() {
        return Err(format!(
            "Could not merge {}: it is the primary checkout's branch.",
            short_branch(source)
        ));
    }
    Ok(WorktreeConfirmation {
        message: format!(
            "Merge {} into {}?",
            short_branch(source),
            short_branch(destination)
        ),
        detail: format!(
            "Merges the work in “{}” into the primary checkout.",
            worktree_label(document, id)
        ),
        confirm: "Merge",
        action: Confirmed::Merge {
            id: id.clone(),
            request,
        },
    })
}

/// The removal of each worktree in `ids`, verified against `inventory`.
/// Refused while panels are bound to one.
fn discard_confirmation(
    document: &Document,
    inventory: &WorktreeInventory,
    ids: &[WorktreeId],
) -> Result<WorktreeConfirmation, String> {
    let mut entries = Vec::new();
    for id in ids {
        let label = worktree_label(document, id);
        let panels = bound_panels(document, id);
        if panels > 0 {
            return Err(format!(
                "Close the {} open in “{label}” first.",
                plural(panels, "panel", "panels")
            ));
        }
        let worktree = document
            .worktrees
            .get(id)
            .filter(|worktree| worktree.status == WorktreeStatus::Ready)
            .ok_or_else(|| format!("“{label}” is not a ready worktree."))?;
        let linked = inventory
            .linked
            .iter()
            .find(|linked| {
                matches!(&linked.checkout,
                    LinkedCheckout::Ready { path: FilePath::Utf8(path) } if *path == worktree.path)
            })
            .ok_or_else(|| format!("Git no longer lists “{label}”."))?;
        let observation = linked
            .observation
            .clone()
            .ok_or_else(|| format!("Cate could not verify “{label}”."))?;
        entries.push(Discard {
            id: id.clone(),
            label,
            request: RemoveWorktreeRequest {
                registration: linked.registration.clone(),
                observation,
            },
        });
    }
    let (message, detail) = match entries.as_slice() {
        [] => return Err("Select a worktree to discard.".into()),
        [only] => (
            format!("Discard “{}”?", only.label),
            "This removes the parallel checkout and keeps a recoverable archive.".to_owned(),
        ),
        many => (
            format!("Delete {} worktrees?", many.len()),
            many.iter()
                .map(|entry| format!("“{}”", entry.label))
                .collect::<Vec<_>>()
                .join(", "),
        ),
    };
    Ok(WorktreeConfirmation {
        message,
        detail,
        confirm: "Discard",
        action: Confirmed::Discard(entries),
    })
}

fn failed(what: &str, error: &DocumentTransportError) -> String {
    format!("{what} failed. {error}")
}

impl WorktreeLifecycle {
    pub fn screen(&self) -> &WorktreeLifecycleScreen {
        &self.screen
    }

    pub fn pending(&self) -> bool {
        self.job.is_some()
    }

    /// Whether `confirmation` is the one shown, not an older equal one.
    fn shows(&self, confirmation: &Arc<WorktreeConfirmation>) -> bool {
        self.screen
            .confirmation
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, confirmation))
    }

    /// Takes a request. A new operation waits for the running one and for
    /// any open confirmation to be answered.
    pub fn act(&mut self, intent: WorktreeIntent) {
        let idle = self.job.is_none() && self.screen.confirmation.is_none();
        let (job, busy) = match intent {
            WorktreeIntent::DismissError => {
                self.screen.error = None;
                return;
            }
            WorktreeIntent::Cancel(confirmation) => {
                if self.shows(&confirmation) {
                    self.screen.confirmation = None;
                    self.screen.busy = None;
                }
                return;
            }
            WorktreeIntent::Confirm(confirmation) => {
                if self.job.is_some() || !self.shows(&confirmation) {
                    return;
                }
                self.screen.confirmation = None;
                let busy = match &confirmation.action {
                    Confirmed::Merge { id, .. } => Some(WorktreeBusy::Worktree(id.clone())),
                    Confirmed::Discard(entries) => entries
                        .first()
                        .map(|entry| WorktreeBusy::Worktree(entry.id.clone())),
                };
                (Job::Apply(confirmation), busy)
            }
            _ if !idle => return,
            WorktreeIntent::Create { name } => (Job::Create { name }, Some(WorktreeBusy::Creating)),
            WorktreeIntent::Update(id) => {
                (Job::Update(id.clone()), Some(WorktreeBusy::Worktree(id)))
            }
            WorktreeIntent::PrepareMerge(id) => (
                Job::PrepareMerge(id.clone()),
                Some(WorktreeBusy::Worktree(id)),
            ),
            WorktreeIntent::PrepareDiscard(ids) => {
                let busy = ids.first().cloned().map(WorktreeBusy::Worktree);
                (Job::PrepareDiscard(ids), busy)
            }
        };
        self.screen.error = None;
        self.screen.busy = busy;
        self.job = Some(job);
    }

    /// Runs the queued request to its end.
    pub async fn step(&mut self, client: &mut LocalReconnectSession) {
        let Some(job) = self.job.take() else {
            return;
        };
        let document = client
            .session()
            .core()
            .projection()
            .map(|projection| projection.confirmed().document.clone());
        let outcome = match (job, document) {
            (_, None) => Err("The workspace document is not loaded yet.".to_owned()),
            (Job::Create { name }, Some(_)) => create(client, &name).await,
            (Job::Update(id), Some(document)) => update(client, &document, &id).await,
            (Job::PrepareMerge(id), Some(document)) => {
                match prepare_merge(client, &document, &id).await {
                    Ok(confirmation) => {
                        self.screen.confirmation = Some(Arc::new(confirmation));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            (Job::PrepareDiscard(ids), Some(document)) => {
                match client.repository_worktrees().await {
                    Ok(inventory) => {
                        discard_confirmation(&document, &inventory, &ids).map(|confirmation| {
                            self.screen.confirmation = Some(Arc::new(confirmation));
                        })
                    }
                    Err(error) => Err(failed("Reading the worktrees", &error)),
                }
            }
            (Job::Apply(confirmation), Some(_)) => apply(client, &confirmation).await,
        };
        // The row stays busy only while its confirmation is open.
        if self.screen.confirmation.is_none() {
            self.screen.busy = None;
        }
        self.screen.error = outcome.err();
    }
}

async fn create(client: &mut LocalReconnectSession, raw: &str) -> Result<(), String> {
    let name = checkout_name(raw).ok_or_else(|| "Please enter a name".to_owned())?;
    let branches = client
        .repository_branches()
        .await
        .map_err(|error| failed("Reading the branches", &error))?;
    let commit = branches
        .head
        .ok_or_else(|| "The primary checkout has no commit to start from yet.".to_owned())?;
    client
        .repository_create_worktree(&CreateWorktreeRequest { name, commit })
        .await
        .map(drop)
        .map_err(|error| failed("Creating the worktree", &error))
}

async fn selection(
    client: &mut LocalReconnectSession,
    document: &Document,
    id: &WorktreeId,
) -> Result<WorktreeRepositorySelection, String> {
    let inventory = client
        .repository_worktrees()
        .await
        .map_err(|error| failed("Reading the worktrees", &error))?;
    worktree_selection(document, &inventory, id)
        .ok_or_else(|| format!("Cate could not verify “{}”.", worktree_label(document, id)))
}

async fn update(
    client: &mut LocalReconnectSession,
    document: &Document,
    id: &WorktreeId,
) -> Result<(), String> {
    let checkout = selection(client, document, id).await?;
    let primary = client
        .repository_branches()
        .await
        .map_err(|error| failed("Reading the branches", &error))?;
    let linked = client
        .repository_worktree_branches(&checkout)
        .await
        .map_err(|error| failed("Reading the worktree branches", &error))?;
    let (Some(base), Some(branch)) = (attached_branch(&primary), attached_branch(&linked)) else {
        return Err(
            "Could not resolve the base branch. Both checkouts must be on a branch.".into(),
        );
    };
    let base_name = short_branch(base);
    let request = UpdateWorktreeRequest {
        checkout,
        primary: base.clone(),
        linked: branch.clone(),
    };
    if !request.valid() {
        return Err(format!("Could not update from {base_name}."));
    }
    match client.repository_update_worktree(&request).await {
        Ok(UpdateWorktreeOutcome::Updated) => Ok(()),
        Ok(UpdateWorktreeOutcome::Conflicts) => Err(format!(
            "Conflicts updating from {base_name}. Open a terminal here to resolve them."
        )),
        Err(error) => Err(failed(&format!("Update from {base_name}"), &error)),
    }
}

async fn prepare_merge(
    client: &mut LocalReconnectSession,
    document: &Document,
    id: &WorktreeId,
) -> Result<WorktreeConfirmation, String> {
    let checkout = selection(client, document, id).await?;
    let primary = client
        .repository_branches()
        .await
        .map_err(|error| failed("Reading the branches", &error))?;
    let linked = client
        .repository_worktree_branches(&checkout)
        .await
        .map_err(|error| failed("Reading the worktree branches", &error))?;
    merge_confirmation(document, id, checkout, &primary, &linked)
}

async fn apply(
    client: &mut LocalReconnectSession,
    confirmation: &WorktreeConfirmation,
) -> Result<(), String> {
    match &confirmation.action {
        Confirmed::Merge { request, .. } => client
            .repository_merge_worktree(request)
            .await
            .map_err(|error| {
                failed(
                    &format!(
                        "Merge {} into {}",
                        short_branch(&request.source),
                        short_branch(&request.destination)
                    ),
                    &error,
                )
            }),
        Confirmed::Discard(entries) => {
            let mut errors = Vec::new();
            for entry in entries {
                if let Err(error) = client.repository_remove_worktree(&entry.request).await {
                    errors.push(failed(&format!("Discarding “{}”", entry.label), &error));
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors.join("\n"))
            }
        }
    }
}
