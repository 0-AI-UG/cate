//! The skills of a workspace: those in `.cate/skills` and their list, their
//! copies in worktree checkouts, the catalog, and what an agent is told of one.
//! Everything here needs trust, which every file change checks again.

mod bundle;
mod github;
pub(crate) mod http;
mod installer;
mod mirror;
mod registry;
mod sources;

use crate::{DocumentHandle, TrustHandle, workspace::SettingsView};
use bundle::{Checkout, Files};
use cate_foundation::{ConfinedFileWriter, sha256_hex};
use cate_model::{
    Batch, EpochId,
    skills::{
        CATE_CLI_SKILL, Frontmatter, SKILL_ENTRY, SkillEntry, SkillOrigin, SkillReference,
        SkillRepo, SkillRepoPreview, SkillSourceRef, SkillSources, SkillState, SkillToInstall,
        WorkspaceSkill, WorkspaceSkills, slug, text_order,
    },
};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode as Code, RpcMethod,
    repository_rpc::{LinkedCheckout, LinkedWorktree},
    skill_rpc as rpc,
    trust_rpc::TrustHealth,
};
use installer::Manifest;
use mirror::Desired;
use registry::Registry;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::sync::watch;

const POLL_WAIT: Duration = Duration::from_secs(25);
const CATE_REPOSITORY: &str = "0-AI-UG/cate";
/// What the live list keeps of a description; the standard allows no more.
const MAX_DESCRIPTION: usize = 1024;
const MAX_LISTED: usize = 500;

/// The skills this runtime carries, by folder.
#[derive(Default)]
pub(crate) struct Bundled(BTreeMap<String, Files>);

impl Bundled {
    pub(crate) async fn open(root: Option<PathBuf>) -> io::Result<Self> {
        let Some(root) = root else {
            return Ok(Self::default());
        };
        let read = move || cate_foundation::installed_engine_skills(&root);
        let members = tokio::task::spawn_blocking(read)
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
        let mut skills: BTreeMap<String, Files> = BTreeMap::new();
        for (member, bytes) in members {
            let skill = member.strip_prefix("skills/");
            if let Some((name, path)) = skill.and_then(|path| path.split_once('/')) {
                let files = skills.entry(name.to_owned()).or_default();
                files.insert(path.to_owned(), bytes);
            }
        }
        Ok(Self(skills))
    }

    /// Cate's own skills as catalog entries. Their IDs are those the published
    /// index gives them, so either way it is the same skill.
    fn entries(&self) -> Vec<SkillEntry> {
        let entry = |(folder, files): (&String, &Files)| {
            let text = String::from_utf8_lossy(files.get(SKILL_ENTRY)?).into_owned();
            let read = Frontmatter::parse(&text);
            let name = read.name().unwrap_or(folder).to_owned();
            Some(SkillEntry {
                skill: SkillToInstall {
                    id: format!("cate/{}", slug(&name)),
                    name,
                    description: read.description(),
                    source: SkillSourceRef {
                        repo: CATE_REPOSITORY.into(),
                        reference: "main".into(),
                        path: format!("skills/{folder}"),
                    },
                },
                stars: None,
                updated_at: None,
                first_party: true,
            })
        };
        self.0.iter().filter_map(entry).collect()
    }
}

/// An install that runs or failed.
struct Install {
    skill: SkillToInstall,
    state: InstallState,
}

enum InstallState {
    /// Everyone who asked for it waits here.
    Running(watch::Receiver<Option<Result<(), RpcError>>>),
    Failed(String),
}

pub(crate) struct Skills {
    epoch: EpochId,
    trust: TrustHandle,
    document: DocumentHandle,
    settings: SettingsView,
    /// The workspace's private folder, for its sources.
    data: PathBuf,
    bundled: Arc<Bundled>,
    registry: Registry,
    installs: Mutex<BTreeMap<String, Install>>,
    on_disk: Mutex<Vec<WorkspaceSkill>>,
    /// One read of the disk at a time, so an older one never wins.
    scan: tokio::sync::Mutex<()>,
    state: watch::Sender<(u64, WorkspaceSkills)>,
}

impl crate::workspace::PromptSkills for Skills {
    fn introduction(&self, folder: PathBuf) -> crate::workspace::SkillRead<'_, String> {
        Box::pin(async move {
            let name = self.automatic()?;
            let skill = self.reference(name, Some(folder)).await;
            let path = skill.path?;
            let about = match skill.description.as_str() {
                "" => String::new(),
                about => format!(" About: {about}"),
            };
            let block = format!(
                "Skill \"{name}\" ({path}):\nBefore work it applies to, read that file and follow it.{about}"
            );
            let block = block.replace("</cate-context", "<\\/cate-context");
            Some(format!("<cate-context>\n{block}\n</cate-context>"))
        })
    }

    fn reference<'a>(
        &'a self,
        name: &'a str,
        folder: Option<PathBuf>,
    ) -> crate::workspace::SkillRead<'a, (String, String)> {
        Box::pin(async move {
            let skill = self.reference(name, folder).await;
            Some((skill.path?, skill.description))
        })
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refused(code: Code, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn file_error(cause: io::Error) -> RpcError {
    let message = match cause.kind() {
        // Those with a message of ours.
        _ if cause.get_ref().is_some() => cause.to_string(),
        io::ErrorKind::AlreadyExists => "The skill's folder changed meanwhile. Try again.".into(),
        _ => format!("The skill's files could not be changed: {cause}"),
    };
    refused(Code::Conflict, message)
}

fn untrusted() -> RpcError {
    refused(Code::Unauthorized, "Skills need a trusted workspace.")
}

/// Every worktree checkout of the workspace that is there.
fn checkouts(root: &Path) -> Vec<(PathBuf, ConfinedFileWriter)> {
    let Ok(inventory) = crate::repository::inventory(root) else {
        return Vec::new();
    };
    let linked = inventory.linked.into_iter();
    linked
        .filter_map(|worktree| open_checkout(root, &worktree))
        .collect()
}

fn open_checkout(root: &Path, worktree: &LinkedWorktree) -> Option<(PathBuf, ConfinedFileWriter)> {
    let LinkedCheckout::Ready { path } = &worktree.checkout else {
        return None;
    };
    let path = crate::workspace::native_path(path.clone()).ok()?;
    let registration = worktree.registration.clone();
    let writer = crate::repository::open_linked_worktree(root, registration);
    Some((path, writer.ok()??))
}

/// The workspace's skills as a checkout should hold them.
fn copies(checkout: &Checkout<'_>, cli_skill: bool, only: Option<&str>) -> io::Result<Desired> {
    let manifest = Manifest::read(checkout)?;
    let names: BTreeSet<String> = match only {
        Some(name) => [name.to_owned()].into(),
        None => {
            let mut names = checkout.folders()?;
            names.extend(manifest.skills.keys().cloned());
            names.into_iter().collect()
        }
    };
    let mut desired = Desired::new();
    for name in names {
        if name == CATE_CLI_SKILL && !cli_skill {
            continue;
        }
        // One too large to copy is left alone where it is.
        match checkout.read(&name) {
            Ok(None) if !manifest.skills.contains_key(&name) => {}
            read => {
                desired.insert(name, read.unwrap_or_default());
            }
        }
    }
    Ok(desired)
}

fn copy_into(
    (path, writer): &(PathBuf, ConfinedFileWriter),
    desired: &Desired,
    only: Option<&str>,
) {
    let copied = Checkout::new(path, writer)
        .and_then(|checkout| mirror::sync(&checkout, path, desired, only));
    if let Err(cause) = copied {
        // The next change tries again.
        eprintln!("Could not copy skills into {}: {cause}", path.display());
    }
}

/// Gives a new worktree the workspace's skills.
pub(crate) fn copy_into_worktree(
    root: &Path,
    identity: (u64, u64),
    worktree: &LinkedWorktree,
    cli_skill: bool,
) {
    let desired = ConfinedFileWriter::open_matching(root, identity).and_then(|writer| {
        let checkout = Checkout::new(root, &writer)?;
        copies(&checkout, cli_skill, None)
    });
    if let Ok(desired) = desired
        && !desired.is_empty()
        && let Some(checkout) = open_checkout(root, worktree)
    {
        copy_into(&checkout, &desired, None);
    }
}

impl Skills {
    pub(crate) fn new(
        epoch: EpochId,
        trust: TrustHandle,
        document: DocumentHandle,
        settings: SettingsView,
        bundled: Arc<Bundled>,
        github_port: Option<u16>,
    ) -> io::Result<Arc<Self>> {
        let github = match github_port {
            Some(port) => github::GitHub::local(port),
            None => github::GitHub::new(),
        };
        let github = github.ok_or_else(|| io::Error::other("no client for skill downloads"))?;
        Ok(Arc::new(Self {
            epoch,
            data: trust.skill_state_directory().to_owned(),
            trust,
            document,
            settings,
            registry: Registry::new(github, bundled.entries()),
            bundled,
            installs: Mutex::default(),
            on_disk: Mutex::default(),
            scan: tokio::sync::Mutex::default(),
            state: watch::Sender::new((1, WorkspaceSkills::default())),
        }))
    }

    /// Reads GitHub as the account `computer` is signed in to.
    pub(crate) fn use_account(&self, computer: crate::computer_agents::ComputerAgentsOwner) {
        self.registry.github().use_account(computer);
    }

    fn trusted(&self) -> bool {
        let trust = self.trust.current();
        trust.trusted && trust.decided && trust.health == TrustHealth::Ready
    }

    /// Whether agents get the `cate-cli` skill.
    fn cli_skill(&self) -> bool {
        self.settings.cli_policy().enabled
    }

    /// The skills every agent gets, whatever it is connected to.
    pub(crate) fn automatic(&self) -> Option<&'static str> {
        (self.trusted() && self.cli_skill()).then_some(CATE_CLI_SKILL)
    }

    /// The skills whose files are in the workspace.
    pub(crate) fn installed_names(&self) -> Vec<String> {
        let state = self.state.borrow();
        let there = state.1.skills.iter();
        there
            .filter(|skill| skill.state == SkillState::Installed)
            .map(|skill| skill.name.clone())
            .collect()
    }

    /// Runs `work` on the files of the trusted workspace.
    async fn in_workspace<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Path, &Checkout<'_>) -> io::Result<T> + Send + 'static,
    ) -> Result<T, RpcError> {
        self.trust
            .write_project_skill(move |root, writer| {
                let checkout = Checkout::new(root, &writer).map_err(file_error)?;
                work(root, &checkout).map_err(file_error)
            })
            .await
    }

    fn publish(&self) {
        let trusted = self.trusted();
        let mut skills: BTreeMap<String, WorkspaceSkill> = BTreeMap::new();
        if trusted {
            for skill in locked(&self.on_disk).iter() {
                skills.insert(skill.name.clone(), skill.clone());
            }
            for (name, install) in locked(&self.installs).iter() {
                let skill = skills
                    .entry(name.clone())
                    .or_insert_with(|| WorkspaceSkill {
                        name: name.clone(),
                        title: install.skill.name.clone(),
                        description: github::short(&install.skill.description, MAX_DESCRIPTION),
                        state: SkillState::Missing,
                        path: self.entry_path(name),
                        origin: None,
                    });
                skill.origin = Some(SkillOrigin {
                    id: install.skill.id.clone(),
                    source: install.skill.source.clone(),
                });
                skill.state = match &install.state {
                    InstallState::Running(_) => SkillState::Installing,
                    InstallState::Failed(cause) => SkillState::Failed(cause.clone()),
                };
            }
        }
        let mut skills: Vec<_> = skills.into_values().collect();
        skills.sort_by(|a, b| text_order(&a.title, &b.title));
        let next = WorkspaceSkills { trusted, skills };
        self.state.send_if_modified(|(revision, state)| {
            let changed = *state != next;
            if changed {
                *revision += 1;
                *state = next;
            }
            changed
        });
    }

    /// SKILL.md of a skill in the workspace itself.
    fn entry_path(&self, name: &str) -> String {
        let path = self.trust.workspace_root().join(bundle::folder(name));
        path.join(SKILL_ENTRY).to_string_lossy().into_owned()
    }

    /// Reads `.cate/skills` again: a person may have changed it by hand.
    pub(crate) async fn rescan(&self) {
        let _scan = self.scan.lock().await;
        let found = self.in_workspace(|root, checkout| {
            let manifest = Manifest::read(checkout)?;
            let mut names: BTreeSet<_> = checkout.folders()?.into_iter().collect();
            names.extend(manifest.skills.keys().cloned());
            names.remove(CATE_CLI_SKILL);
            let mut found = Vec::new();
            for name in names.into_iter().take(MAX_LISTED) {
                let listed = manifest.skills.get(&name);
                let entry = checkout.entry(&name);
                if entry.is_none() && listed.is_none() {
                    continue;
                }
                let read = entry.as_deref().map(Frontmatter::parse);
                let title = read.as_ref().and_then(|read| read.name());
                let described = read.as_ref().map(Frontmatter::description);
                let described = described.filter(|text| !text.is_empty());
                let described =
                    described.or_else(|| listed.map(|listed| listed.description.clone()));
                let path = root.join(bundle::folder(&name)).join(SKILL_ENTRY);
                found.push(WorkspaceSkill {
                    title: github::short(title.unwrap_or(&name), 200),
                    description: github::short(&described.unwrap_or_default(), MAX_DESCRIPTION),
                    state: match entry {
                        Some(_) => SkillState::Installed,
                        None => SkillState::Missing,
                    },
                    path: path.to_string_lossy().into_owned(),
                    origin: listed.map(|listed| SkillOrigin {
                        id: listed.id.clone(),
                        source: listed.source.clone(),
                    }),
                    name,
                });
            }
            Ok(found)
        });
        match found.await {
            Ok(found) => *locked(&self.on_disk) = found,
            Err(cause) if cause.code == Code::Unauthorized => locked(&self.on_disk).clear(),
            Err(cause) => eprintln!("The skills could not be read: {}", cause.message),
        }
        self.publish();
    }

    /// Cate's own skill as the workspace should hold it.
    fn own_skill(&self) -> Desired {
        let own = self.bundled.0.get(CATE_CLI_SKILL);
        let Some(own) = own.filter(|_| self.cli_skill()) else {
            return Desired::new();
        };
        [(CATE_CLI_SKILL.to_owned(), Some(own.clone()))].into()
    }

    /// Brings Cate's copies up to date; `only` names the one skill to look at.
    async fn sync(&self, only: Option<String>) {
        let (own, cli_skill) = (self.own_skill(), self.cli_skill());
        let synced = self.in_workspace(move |root, checkout| {
            let only = only.as_deref();
            // Without a copy of its own a runtime leaves what is there.
            if !(own.is_empty() && cli_skill) && only.is_none_or(|name| name == CATE_CLI_SKILL) {
                mirror::sync(checkout, root, &own, Some(CATE_CLI_SKILL))?;
            }
            let checkouts = checkouts(root);
            if !checkouts.is_empty() {
                let desired = copies(checkout, cli_skill, only)?;
                for checkout in &checkouts {
                    copy_into(checkout, &desired, only);
                }
            }
            Ok(())
        });
        if let Err(cause) = synced.await
            && cause.code != Code::Unauthorized
        {
            eprintln!("The skills could not be copied: {}", cause.message);
        }
    }

    /// Follows trust and the settings: Cate's copies, and the files of listed
    /// skills this machine does not have.
    pub(crate) async fn drive(self: Arc<Self>) {
        let mut trust = self.trust.subscribe();
        let mut settings = self.settings.clone();
        let mut known = (false, self.cli_skill());
        loop {
            trust.borrow_and_update();
            let now = (self.trusted(), self.cli_skill());
            if now.0 != known.0 {
                self.rescan().await;
            }
            if now.0 && now != known {
                self.sync(None).await;
            }
            if now.0 && !known.0 {
                let skills = self.clone();
                tokio::spawn(async move { skills.fetch_missing().await });
            }
            known = now;
            tokio::select! {
                changed = trust.changed() => if changed.is_err() { return },
                changed = settings.changed() => if changed.is_err() { return },
            }
        }
    }

    async fn fetch_missing(self: Arc<Self>) {
        let skills = self.state.borrow().1.skills.clone();
        for skill in skills {
            if skill.state == SkillState::Missing
                && let Some(install) = skill.to_install()
                && let Err(cause) = self.install(install).await
            {
                let name = &skill.name;
                eprintln!("The skill {name} could not be fetched: {}", cause.message);
            }
        }
    }

    /// Installs a skill, or its latest version over the one that is there.
    /// Answers once its files are in place; asked again meanwhile, it installs
    /// once. It goes on when the one who asked is gone.
    async fn install(self: &Arc<Self>, skill: SkillToInstall) -> Result<String, RpcError> {
        let name = skill.folder();
        if name == CATE_CLI_SKILL {
            let message = format!("{name} comes with Cate and is always there");
            return Err(refused(Code::Conflict, message));
        }
        if !self.trusted() {
            return Err(untrusted());
        }
        let (done, mut result) = watch::channel(None);
        let start = {
            let mut installs = locked(&self.installs);
            match installs.get(&name) {
                Some(Install {
                    skill: running,
                    state: InstallState::Running(waiting),
                }) => {
                    if running.id != skill.id {
                        let message = format!("Another skill named {name} is being installed");
                        return Err(refused(Code::Conflict, message));
                    }
                    result = waiting.clone();
                    false
                }
                _ => {
                    let state = InstallState::Running(result.clone());
                    let skill = skill.clone();
                    installs.insert(name.clone(), Install { skill, state });
                    true
                }
            }
        };
        if start {
            self.publish();
            let (skills, name) = (self.clone(), name.clone());
            tokio::spawn(async move {
                let result = skills.download(&skill).await;
                skills.settle(name, skill, &result).await;
                if result.is_ok() {
                    skills.sync(None).await;
                }
                done.send_replace(Some(result));
            });
        }
        let result = result.wait_for(Option::is_some).await;
        let result = result.map_err(|_| refused(Code::Gone, "The install was stopped."))?;
        result.clone().expect("a finished install").map(|()| name)
    }

    async fn download(&self, skill: &SkillToInstall) -> Result<(), RpcError> {
        let wanted = skill.clone();
        // A name that is taken needs no download.
        self.in_workspace(move |_, checkout| {
            installer::check_free(checkout, &Manifest::read(checkout)?, &wanted)
        })
        .await?;
        let own = self.registry.bundled(&skill.id);
        let own = own.and_then(|source| source.path.strip_prefix("skills/"));
        let own = own.and_then(|folder| self.bundled.0.get(folder));
        let files = match own {
            Some(files) => files.clone(),
            None => {
                let files = self.registry.github().files(&skill.source).await;
                files.map_err(|cause| refused(Code::Gone, cause))?
            }
        };
        let skill = skill.clone();
        self.in_workspace(move |root, checkout| {
            crate::repository::worktrees::start::ignore_cate_folder(root, checkout.writer)?;
            installer::install(checkout, &skill, files)
        })
        .await
    }

    /// Ends an install. One that failed stays listed, unless it was an update:
    /// that leaves the skill as it was.
    async fn settle(&self, name: String, skill: SkillToInstall, result: &Result<(), RpcError>) {
        let there = {
            let name = name.clone();
            self.in_workspace(move |_, checkout| Ok(checkout.entry(&name).is_some()))
        };
        let state = match result {
            Err(cause) if !there.await.unwrap_or(false) => {
                Some(InstallState::Failed(cause.message.clone()))
            }
            _ => None,
        };
        // Its files are read before it stops being on its way.
        self.rescan().await;
        let mut installs = locked(&self.installs);
        match state {
            Some(state) => installs.insert(name, Install { skill, state }),
            None => installs.remove(&name),
        };
        drop(installs);
        self.publish();
    }

    /// Removes a skill from the workspace: its files, its row, its copies and
    /// everywhere the canvases hold it.
    async fn uninstall(&self, name: String) -> Result<(), RpcError> {
        if !self.trusted() {
            return Err(untrusted());
        }
        if name == CATE_CLI_SKILL {
            let message = format!("{name} comes with Cate and is always there");
            return Err(refused(Code::Conflict, message));
        }
        let known = locked(&self.on_disk).iter().any(|skill| skill.name == name);
        let failed = match locked(&self.installs).get(&name).map(|one| &one.state) {
            Some(InstallState::Running(_)) => {
                return Err(refused(Code::Conflict, "This skill is being installed"));
            }
            failed => failed.is_some(),
        };
        // A failed install left nothing behind to remove.
        if known {
            let name = name.clone();
            self.in_workspace(move |_, checkout| installer::uninstall(checkout, &name))
                .await?;
        } else if !failed {
            return Err(refused(Code::Gone, format!("No skill named {name}")));
        }
        locked(&self.installs).remove(&name);
        self.rescan().await;
        self.sync(None).await;
        self.take_off_canvases(&name).await
    }

    async fn take_off_canvases(&self, name: &str) -> Result<(), RpcError> {
        let failed = |_| {
            let message = format!("{name} is uninstalled, but could not be taken off the canvas.");
            refused(Code::Conflict, message)
        };
        let snapshot = self.document.snapshot().await.map_err(failed)?;
        let document = &snapshot.document;
        let placed = document.skill_placements(name).into_iter();
        let operations: Vec<_> = placed
            .filter_map(|(_, id)| document.take_skill_out(&id, name))
            .collect();
        if operations.is_empty() {
            return Ok(());
        }
        let batch = Batch {
            operations,
            discard: Default::default(),
        };
        let applied = self.document.apply_as_caller(batch).await;
        applied.map(drop).map_err(failed)
    }

    /// What an agent working in `folder` is told of a skill. In a checkout it
    /// gets the copy there, brought up to date first.
    pub(crate) async fn reference(&self, name: &str, folder: Option<PathBuf>) -> SkillReference {
        let (own, cli_skill) = (self.own_skill(), self.cli_skill());
        let name = name.to_owned();
        let read = self.in_workspace(move |root, checkout| {
            let only = Some(name.as_str());
            if name == CATE_CLI_SKILL && !own.is_empty() {
                mirror::sync(checkout, root, &own, only)?;
            }
            let Some(entry) = checkout.entry(&name) else {
                return Ok(SkillReference::default());
            };
            let relative = bundle::folder(&name).join(SKILL_ENTRY);
            let folder = folder.unwrap_or_else(|| root.to_owned());
            let here = folder == root || {
                let checkouts = checkouts(root).into_iter();
                let mut working = checkouts.filter(|(path, _)| *path == folder);
                working.next().is_some_and(|working| {
                    if let Ok(desired) = copies(checkout, cli_skill, only) {
                        copy_into(&working, &desired, only);
                    }
                    let copy = Checkout::new(&working.0, &working.1);
                    copy.is_ok_and(|copy| copy.entry(&name).is_some())
                })
            };
            let path = if here { relative } else { root.join(relative) };
            Ok(SkillReference {
                description: Frontmatter::parse(&entry).description(),
                path: Some(path.to_string_lossy().into_owned()),
            })
        });
        read.await.unwrap_or_default()
    }

    async fn sources(&self) -> Result<sources::Sources, RpcError> {
        let data = self.data.clone();
        self.in_workspace(move |_, _| sources::read(&data)).await
    }

    async fn index(
        &self,
        request: rpc::SkillIndexRequest,
    ) -> Result<rpc::SkillIndexPage, RpcError> {
        let sources = self.sources().await?;
        if request.refresh && request.after.is_none() {
            self.registry.refresh();
        }
        let catalog = self.registry.catalog(&sources).await;
        let revision = sha256_hex(&serde_json::to_vec(&catalog).unwrap_or_default());
        let start = match request.after {
            None => 0,
            Some(after) if after.revision == revision => after.offset as usize,
            Some(_) => return Err(refused(Code::Conflict, "The catalog changed meanwhile.")),
        };
        let mut size = 0;
        let mut skills = Vec::new();
        for entry in catalog.iter().skip(start) {
            size += serde_json::to_vec(entry).map_or(0, |entry| entry.len());
            if size > rpc::MAX_INDEX_PAGE_BYTES && !skills.is_empty() {
                break;
            }
            skills.push(entry.clone());
        }
        let end = start + skills.len();
        let next = (end < catalog.len()).then_some(rpc::SkillIndexCursor {
            revision,
            offset: end as u32,
        });
        Ok(rpc::SkillIndexPage { skills, next })
    }

    async fn preview(&self, repo: SkillRepo) -> Result<SkillRepoPreview, RpcError> {
        let sources = self.sources().await?;
        let preview = self.registry.preview(&repo, &sources).await;
        let mut preview = preview.map_err(|cause| refused(Code::Gone, cause))?;
        // More than anyone reads, and it has to fit one answer.
        preview.skills.truncate(400);
        for skill in &mut preview.skills {
            skill.description = github::short(&skill.description, 500);
        }
        Ok(preview)
    }

    async fn change_sources(
        &self,
        change: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
    ) -> Result<(), RpcError> {
        let data = self.data.clone();
        self.in_workspace(move |_, _| change(&data)).await
    }

    async fn installed(
        &self,
        after: Option<rpc::SkillsCursor>,
    ) -> Result<rpc::SkillsUpdate, RpcError> {
        let mut state = self.state.subscribe();
        let current = |at: u64| {
            let after = after.as_ref().filter(|after| after.epoch == self.epoch);
            after.is_some_and(|after| after.revision == at)
        };
        let _ = tokio::time::timeout(POLL_WAIT, state.wait_for(|(at, _)| !current(*at))).await;
        let state = state.borrow();
        Ok(rpc::SkillsUpdate {
            cursor: rpc::SkillsCursor {
                epoch: self.epoch.clone(),
                revision: state.0,
            },
            skills: (!current(state.0)).then(|| state.1.clone()),
        })
    }

    pub(crate) async fn call(self: &Arc<Self>, request: cate_transport::RpcRequest) -> Reply {
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(cause) => return Reply::Error(cause),
        };
        let valid = match &call {
            rpc::Call::Install(skill) => skill.valid(),
            rpc::Call::Uninstall(skill) => skill.valid(),
            rpc::Call::PreviewSource(repo) | rpc::Call::AddSource(repo) => repo.valid(),
            rpc::Call::RemoveSource(repo) => repo.valid(),
            _ => true,
        };
        if !valid {
            let message = "This names no skill or repository Cate can use.";
            return Reply::Error(refused(Code::InvalidRequest, message));
        }
        match call {
            rpc::Call::Installed(after) => reply::<rpc::Installed>(self.installed(after).await),
            _ if !self.trusted() => Reply::Error(untrusted()),
            rpc::Call::Rescan(()) => {
                self.rescan().await;
                reply::<rpc::Rescan>(Ok(()))
            }
            rpc::Call::Index(request) => reply::<rpc::Index>(self.index(request).await),
            rpc::Call::Install(skill) => {
                let name = self.install(skill).await;
                reply::<rpc::Install>(name.map(|name| rpc::SkillNamed { name }))
            }
            rpc::Call::Uninstall(skill) => {
                reply::<rpc::Uninstall>(self.uninstall(skill.name).await)
            }
            rpc::Call::Sources(()) => {
                let sources = match self.sources().await {
                    Ok(sources) => sources,
                    Err(cause) => return Reply::Error(cause),
                };
                reply::<rpc::Sources>(Ok(SkillSources {
                    added: self.registry.states(&sources).await,
                    removed: sources.removed,
                }))
            }
            rpc::Call::PreviewSource(repo) => reply::<rpc::PreviewSource>(self.preview(repo).await),
            rpc::Call::AddSource(repo) => {
                let added = self.change_sources(move |data| sources::add(data, repo));
                reply::<rpc::AddSource>(added.await)
            }
            rpc::Call::RemoveSource(named) => {
                let cates = self.registry.is_cates(&named.repo).await;
                let removed =
                    self.change_sources(move |data| sources::remove(data, &named.repo, cates));
                reply::<rpc::RemoveSource>(removed.await)
            }
            rpc::Call::RestoreSources(()) => {
                reply::<rpc::RestoreSources>(self.change_sources(sources::restore).await)
            }
        }
    }
}

fn reply<M: RpcMethod>(result: Result<M::Output, RpcError>) -> Reply {
    let failed = |_| Reply::Error(refused(Code::Internal, "The answer could not be written."));
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(failed),
        Err(cause) => Reply::Error(cause),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &Path, arguments: &[&str]) {
        let done = std::process::Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(done.status.success(), "{arguments:?}");
    }

    #[tokio::test]
    async fn a_skills_path_is_given_from_where_the_agent_works() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap().join("p");
        let side = root.parent().unwrap().join("side");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "start"]);
        let side_name = side.to_str().unwrap();
        git(&root, &["worktree", "add", "-q", "-b", "side", side_name]);
        let folder = root.join(".cate/skills/pdf");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join(SKILL_ENTRY),
            "---\nname: pdf\ndescription: Reads PDFs\n---\n",
        )
        .unwrap();

        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let guard = Arc::new(crate::PanelDocumentGuard::stateless().unwrap());
        let document = endpoint.start_document(guard).await.unwrap();
        let settings = crate::workspace::MachineSettings::open(
            document.endpoint.paths().directory(),
            document.endpoint.epoch().clone(),
        )
        .await
        .unwrap();
        let owner = document.endpoint.clone().open_trust(settings.view());
        let owner = owner.await.unwrap();
        let skills = Skills::new(
            document.endpoint.epoch().clone(),
            owner.handle(),
            document.handle.clone(),
            settings.view(),
            Arc::default(),
            Some(1),
        )
        .unwrap();
        let given = |folder: &Path| skills.reference("pdf", Some(folder.to_owned()));
        assert_eq!(given(&root).await.path, None, "untrusted");

        let trust = owner.handle();
        trust
            .change(cate_protocol::trust_rpc::TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let relative = ".cate/skills/pdf/SKILL.md";
        let here = given(&root).await;
        assert_eq!(here.path.as_deref(), Some(relative));
        assert_eq!(here.description, "Reads PDFs");
        assert!(!side.join(relative).exists());
        assert_eq!(given(&side).await.path.as_deref(), Some(relative));
        assert!(side.join(relative).is_file(), "brought up to date first");
        let elsewhere = given(fixture.root()).await.path.unwrap();
        assert_eq!(elsewhere, root.join(relative).to_string_lossy());
    }
}
