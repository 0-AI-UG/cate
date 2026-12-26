//! The shown workspace's skills: the live list from its runtime, the catalog
//! while someone adds one, and what was asked of either. The skills menu of the
//! canvas toolbar and the skills on the canvas draw it.

use super::background::Background;
use cate_client::{DocumentConnectionIssue, ReconnectState};
use cate_desktop::{DocumentTransportError, LocalReconnectSession, RepositoryRequests};
use cate_model::skills::{
    SkillEntry, SkillRepo, SkillRepoPreview, SkillSources, SkillState, SkillToInstall,
    WorkspaceSkill, WorkspaceSkills, catalog::skill_to_reinstall,
};
use cate_protocol::{RpcErrorCode, RpcMethod, skill_rpc as rpc};
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;

const RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub(super) enum SkillsIntent {
    /// Someone looks at the list: read what a person put there by hand.
    Rescan,
    /// Adds a skill, or its latest version.
    Install(SkillToInstall),
    /// Installs a placed skill again, by its folder, from where it came from
    /// or else from the catalog.
    Reinstall(String),
    Uninstall(String),
    /// Loads the catalog, unless it is there; `fresh` reads it again.
    Catalog {
        fresh: bool,
    },
    /// Looks into a repository; `None` forgets what was found.
    LookUp(Option<SkillRepo>),
    AddRepo(SkillRepo),
    RemoveRepo(String),
    RestoreRepos,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Catalog {
    /// `None` until it was read once.
    pub index: Option<Arc<Vec<SkillEntry>>>,
    pub sources: Arc<SkillSources>,
    pub loading: bool,
    pub error: Option<String>,
}

/// What looking into a repository came to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum LookUp {
    #[default]
    None,
    /// A look, or the change it led to.
    Working,
    Found {
        named: SkillRepo,
        repo: String,
        /// Its skills the catalog does not have.
        fresh: usize,
    },
    Failed(String),
    /// The catalog has changed: this repository was added, or, without one,
    /// those removed are back.
    Done(Option<String>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SkillsScreen {
    /// `None` until the runtime told them.
    pub workspace: Option<Arc<WorkspaceSkills>>,
    pub catalog: Catalog,
    pub look_up: LookUp,
}

impl SkillsScreen {
    pub(super) fn skill(&self, name: &str) -> Option<&WorkspaceSkill> {
        self.workspace.as_ref()?.get(name)
    }
}

type Answer<T> = Result<T, String>;

/// An act in the background, and what it fails with.
struct Act {
    of: Background<Answer<()>>,
    /// Of an install: where the list shows a failure itself.
    installs: Option<String>,
    /// The catalog is read again after it.
    changes_catalog: bool,
    looks: bool,
    done: Option<String>,
}

type CatalogRead = (Vec<SkillEntry>, SkillSources);

#[derive(Default)]
pub(super) struct SkillsOwner {
    screen: SkillsScreen,
    connected: bool,
    cursor: Option<rpc::SkillsCursor>,
    poll: Background<Result<rpc::SkillsUpdate, ()>>,
    catalog: Background<Answer<CatalogRead>>,
    look: Background<Answer<(SkillRepo, SkillRepoPreview)>>,
    acts: Vec<Act>,
}

/// The runtime's words where it said why, else `failed`.
fn reason(cause: &DocumentTransportError, failed: &str) -> String {
    match cause {
        DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error))
            if !matches!(
                error.code,
                RpcErrorCode::Internal | RpcErrorCode::DeadlineExceeded
            ) && !error.message.is_empty() =>
        {
            sentence(&error.message)
        }
        _ => failed.to_owned(),
    }
}

fn sentence(text: &str) -> String {
    match text.ends_with(['.', '!', '?']) {
        true => text.to_owned(),
        false => format!("{text}."),
    }
}

async fn read_catalog(requests: RepositoryRequests, fresh: bool) -> Answer<CatalogRead> {
    let failed = |cause| reason(&cause, "Couldn’t load the catalog.");
    'again: for _ in 0..3 {
        let mut request = rpc::SkillIndexRequest {
            refresh: fresh,
            after: None,
        };
        let mut index = Vec::new();
        loop {
            match requests.call::<rpc::Index>(&request).await {
                Ok(page) => {
                    index.extend(page.skills);
                    request.after = page.next;
                }
                // It changed between two pages.
                Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)))
                    if error.code == RpcErrorCode::Conflict && request.after.is_some() =>
                {
                    continue 'again;
                }
                Err(cause) => return Err(failed(cause)),
            }
            if request.after.is_none() {
                break;
            }
        }
        let sources = requests.call::<rpc::Sources>(&()).await;
        return Ok((index, sources.map_err(failed)?));
    }
    Err("Couldn’t load the catalog.".into())
}

impl SkillsOwner {
    pub(super) fn screen(&self) -> &SkillsScreen {
        &self.screen
    }

    fn live(client: Option<&LocalReconnectSession>) -> Option<&LocalReconnectSession> {
        client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
    }

    pub(super) fn act(
        &mut self,
        client: Option<&LocalReconnectSession>,
        intent: SkillsIntent,
        ended: &Arc<Notify>,
    ) {
        if let SkillsIntent::LookUp(None) = intent {
            self.look = Background::default();
            self.screen.look_up = LookUp::None;
            return;
        }
        let Some(requests) = Self::live(client).map(LocalReconnectSession::repository_requests)
        else {
            return;
        };
        match intent {
            SkillsIntent::Rescan => {
                // What it finds arrives with the list.
                tokio::spawn(async move { requests.call::<rpc::Rescan>(&()).await });
            }
            SkillsIntent::Install(skill) => {
                let failed = format!("Could not install {}.", skill.name);
                let folder = skill.folder();
                self.start::<rpc::Install>(requests, skill, failed, ended);
                if let Some(act) = self.acts.last_mut() {
                    act.installs = Some(folder);
                }
            }
            SkillsIntent::Reinstall(name) => {
                let known = self.screen.skill(&name).cloned();
                self.run(Some(name.clone()), ended, async move {
                    let unknown = format!(
                        "Could not tell where {name} comes from. Add it from Skills in the canvas toolbar."
                    );
                    // The catalog is asked only when the workspace no longer
                    // knows the source.
                    let index = match known.as_ref().and_then(WorkspaceSkill::to_install) {
                        Some(_) => Vec::new(),
                        None => read_catalog(requests.clone(), false)
                            .await
                            .map_or_else(|_| Vec::new(), |(index, _)| index),
                    };
                    let from = skill_to_reinstall(&name, known.as_ref(), &index).ok_or(unknown)?;
                    let failed = format!("Could not install {name}.");
                    let answer = requests.call::<rpc::Install>(&from).await;
                    answer.map(drop).map_err(|cause| reason(&cause, &failed))
                });
            }
            SkillsIntent::Uninstall(name) => {
                let failed = format!("Could not uninstall {name}.");
                self.start::<rpc::Uninstall>(requests, rpc::SkillNamed { name }, failed, ended);
            }
            SkillsIntent::Catalog { fresh } => self.load_catalog(requests, fresh, ended),
            SkillsIntent::LookUp(Some(named)) => {
                self.screen.look_up = LookUp::Working;
                self.look.start(ended, async move {
                    let found = requests.call::<rpc::PreviewSource>(&named).await;
                    let failed = |cause| reason(&cause, "Could not read that repository.");
                    found.map(|found| (named, found)).map_err(failed)
                });
            }
            SkillsIntent::LookUp(None) => {}
            SkillsIntent::AddRepo(repo) => {
                let (name, failed) = (repo.repo.clone(), "Could not add that repository.");
                self.start::<rpc::AddSource>(requests, repo, failed.into(), ended);
                self.looks(Some(name));
            }
            SkillsIntent::RestoreRepos => {
                let failed = "Could not restore the repositories.";
                self.start::<rpc::RestoreSources>(requests, (), failed.into(), ended);
                self.looks(None);
            }
            SkillsIntent::RemoveRepo(repo) => {
                let failed = format!("Could not remove {repo}.");
                let named = rpc::SkillSourceNamed { repo };
                self.start::<rpc::RemoveSource>(requests, named, failed, ended);
                if let Some(act) = self.acts.last_mut() {
                    act.changes_catalog = true;
                }
            }
        }
    }

    /// The act just started belongs to the "Add repository" list.
    fn looks(&mut self, done: Option<String>) {
        self.screen.look_up = LookUp::Working;
        if let Some(act) = self.acts.last_mut() {
            (act.changes_catalog, act.looks, act.done) = (true, true, done);
        }
    }

    fn start<M: RpcMethod>(
        &mut self,
        requests: RepositoryRequests,
        params: M::Params,
        failed: String,
        ended: &Arc<Notify>,
    ) where
        M::Params: Send + Sync + 'static,
        M::Output: Send,
    {
        self.run(None, ended, async move {
            let answer = requests.call::<M>(&params).await;
            answer.map(drop).map_err(|cause| reason(&cause, &failed))
        });
    }

    fn run(
        &mut self,
        installs: Option<String>,
        ended: &Arc<Notify>,
        act: impl Future<Output = Answer<()>> + Send + 'static,
    ) {
        let mut of = Background::default();
        of.start(ended, act);
        self.acts.push(Act {
            of,
            installs,
            changes_catalog: false,
            looks: false,
            done: None,
        });
    }

    fn load_catalog(&mut self, requests: RepositoryRequests, fresh: bool, ended: &Arc<Notify>) {
        self.screen.catalog.loading = true;
        self.screen.catalog.error = None;
        self.catalog.start(ended, read_catalog(requests, fresh));
    }

    /// Takes what came in and asks for what comes next. Answers what to tell
    /// the person, if anything failed that shows nowhere else.
    pub(super) fn reconcile(
        &mut self,
        client: Option<&LocalReconnectSession>,
        ended: &Arc<Notify>,
    ) -> Option<String> {
        let Some(client) = Self::live(client) else {
            if self.connected {
                *self = Self::default();
            }
            return None;
        };
        self.connected = true;
        let requests = || client.repository_requests();
        match self.poll.take() {
            Some(Ok(update)) => {
                self.cursor = Some(update.cursor);
                if let Some(skills) = update.skills {
                    self.screen.workspace = Some(Arc::new(skills));
                }
            }
            Some(Err(())) => self.cursor = None,
            None => {}
        }
        if !self.poll.running() {
            let (requests, after) = (requests(), self.cursor.clone());
            self.poll.start(ended, async move {
                let update = requests.call::<rpc::Installed>(&after).await;
                if update.is_err() {
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                update.map_err(drop)
            });
        }
        if let Some(read) = self.catalog.take() {
            let catalog = &mut self.screen.catalog;
            catalog.loading = false;
            match read {
                Ok((index, sources)) => {
                    catalog.index = Some(Arc::new(index));
                    catalog.sources = Arc::new(sources);
                }
                Err(cause) => catalog.error = Some(cause),
            }
        }
        if let Some(found) = self.look.take() {
            self.screen.look_up = match found {
                Ok((named, found)) => looked_up(named, &found),
                Err(cause) => LookUp::Failed(cause),
            };
        }
        let mut told = None;
        let mut reload = false;
        for mut act in std::mem::take(&mut self.acts) {
            let Some(ended) = act.of.take() else {
                self.acts.push(act);
                continue;
            };
            match ended {
                Ok(()) => {
                    reload |= act.changes_catalog;
                    if act.looks {
                        self.screen.look_up = LookUp::Done(act.done);
                    }
                }
                Err(cause) if act.looks => self.screen.look_up = LookUp::Failed(cause),
                // The skill itself says that it failed.
                Err(_) if act.installs.is_some_and(|name| self.shows_failure(&name)) => {}
                Err(cause) => told = Some(cause),
            }
        }
        if reload {
            self.load_catalog(requests(), false, ended);
        }
        told
    }

    fn shows_failure(&self, name: &str) -> bool {
        let skill = self.screen.skill(name);
        skill.is_some_and(|skill| matches!(skill.state, SkillState::Failed(_)))
    }
}

/// What a repository offers: only what the catalog does not have is new.
fn looked_up(named: SkillRepo, found: &SkillRepoPreview) -> LookUp {
    let repo = found.repo.clone();
    match found
        .skills
        .iter()
        .filter(|skill| !skill.in_catalog)
        .count()
    {
        0 if found.skills.is_empty() => LookUp::Failed(format!("{repo} has no skills.")),
        0 => LookUp::Failed(format!("The catalog has {repo} already.")),
        fresh => LookUp::Found { named, repo, fresh },
    }
}

/// What uninstalling a skill takes with it, for the person to agree to.
pub(super) fn uninstall_question(name: &str, placed: usize) -> String {
    let canvas = match placed {
        0 => String::new(),
        1 => " and removes it from the canvas (1 place)".into(),
        placed => format!(" and removes it from the canvas ({placed} places)"),
    };
    format!("This deletes .cate/skills/{name}{canvas}.")
}

/// What installs a skill a person picked from the catalog; `Err` says why it
/// cannot be, and nothing is to do for one that is there.
pub(super) fn to_add(
    screen: &SkillsScreen,
    skill: &SkillToInstall,
) -> Result<Option<SkillToInstall>, String> {
    let folder = skill.folder();
    let Some(here) = screen.skill(&folder) else {
        return Ok(Some(skill.clone()));
    };
    if here
        .origin
        .as_ref()
        .is_none_or(|origin| origin.id != skill.id)
    {
        return Err(format!(
            "Another skill named {folder} is already in this workspace."
        ));
    }
    let there = matches!(here.state, SkillState::Installed | SkillState::Installing);
    Ok((!there).then(|| skill.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::skills::{SkillOrigin, SkillPreview, SkillSourceRef};

    fn repo() -> SkillRepo {
        SkillRepo::parse("acme/skills").unwrap()
    }

    #[test]
    fn a_repository_offers_only_what_the_catalog_does_not_have() {
        let found = |known: &[bool]| SkillRepoPreview {
            repo: "acme/skills".into(),
            stars: None,
            skills: known
                .iter()
                .map(|in_catalog| SkillPreview {
                    name: "one".into(),
                    description: String::new(),
                    in_catalog: *in_catalog,
                })
                .collect(),
        };
        let failed = |text: &str| LookUp::Failed(text.into());
        assert_eq!(
            looked_up(repo(), &found(&[])),
            failed("acme/skills has no skills.")
        );
        assert_eq!(
            looked_up(repo(), &found(&[true, true])),
            failed("The catalog has acme/skills already.")
        );
        let LookUp::Found { fresh, .. } = looked_up(repo(), &found(&[true, false, false])) else {
            panic!("nothing found");
        };
        assert_eq!(fresh, 2);
    }

    #[test]
    fn uninstalling_says_what_goes_with_it() {
        let ask = |placed| uninstall_question("pdf", placed);
        assert_eq!(ask(0), "This deletes .cate/skills/pdf.");
        assert_eq!(
            ask(1),
            "This deletes .cate/skills/pdf and removes it from the canvas (1 place)."
        );
        assert_eq!(
            ask(2),
            "This deletes .cate/skills/pdf and removes it from the canvas (2 places)."
        );
    }

    #[test]
    fn a_picked_skill_is_installed_unless_it_is_there_or_its_name_is_taken() {
        let source = SkillSourceRef {
            repo: "acme/skills".into(),
            reference: "main".into(),
            path: "pdf".into(),
        };
        let skill = SkillToInstall {
            id: "acme/pdf".into(),
            name: "PDF".into(),
            description: String::new(),
            source: source.clone(),
        };
        let screen = |id: Option<&str>, state: SkillState| SkillsScreen {
            workspace: Some(Arc::new(WorkspaceSkills {
                trusted: true,
                skills: vec![WorkspaceSkill {
                    name: "pdf".into(),
                    title: "PDF".into(),
                    description: String::new(),
                    state,
                    path: String::new(),
                    origin: id.map(|id| SkillOrigin {
                        id: id.into(),
                        source: source.clone(),
                    }),
                }],
            })),
            ..Default::default()
        };
        assert!(to_add(&SkillsScreen::default(), &skill).unwrap().is_some());
        let own = Some("acme/pdf");
        for (state, installs) in [
            (SkillState::Installed, false),
            (SkillState::Installing, false),
            (SkillState::Failed("x".into()), true),
            (SkillState::Missing, true),
        ] {
            let add = to_add(&screen(own, state), &skill).unwrap();
            assert_eq!(add.is_some(), installs);
        }
        for other in [None, Some("other/pdf")] {
            let refused = to_add(&screen(other, SkillState::Installed), &skill);
            assert_eq!(
                refused.unwrap_err(),
                "Another skill named pdf is already in this workspace."
            );
        }
    }
}
