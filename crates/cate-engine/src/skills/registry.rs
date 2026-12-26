//! The catalog: the skills the runtime carries, the curated index and the
//! repositories the workspace added. Each folder of a repository is in it once;
//! the earlier of these wins.

use super::{
    github::{GitHub, in_parts},
    sources::{Source, Sources},
};
use cate_model::skills::{
    CATE_CLI_SKILL, SkillEntry, SkillPreview, SkillRepo, SkillRepoPreview, SkillSource,
    SkillSourceRef, slug,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::OnceCell, time::Instant};

const INDEX_AGE: Duration = Duration::from_secs(30 * 60);
const REPO_AGE: Duration = Duration::from_secs(10 * 60);
/// The index as of this build, until the published one can be read.
const SEED: &[u8] = include_bytes!("../../../../assets/registry/skills-index.json");

type Entries = Arc<Vec<SkillEntry>>;
type Crawled = Result<Entries, String>;
type RepoKey = (String, Option<String>, Option<String>);

/// One read, shared by everyone who asks while it runs or is young.
struct Read<T> {
    at: Instant,
    result: Arc<OnceCell<T>>,
}

impl<T> Read<T> {
    fn new() -> Self {
        Self {
            at: Instant::now(),
            result: Arc::default(),
        }
    }
}

pub(super) struct Registry {
    github: GitHub,
    bundled: Vec<SkillEntry>,
    index: Mutex<Option<Read<Entries>>>,
    /// The index last read, for when it cannot be read again.
    known: Mutex<Option<Entries>>,
    crawls: Mutex<HashMap<RepoKey, Read<Crawled>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The entries of an index file; a row that is no skill is left out.
fn parse_index(bytes: &[u8]) -> Option<Vec<SkillEntry>> {
    #[derive(Deserialize)]
    struct Index {
        skills: Vec<Value>,
    }
    let index: Index = serde_json::from_slice(bytes).ok()?;
    let rows = index.skills.into_iter().filter_map(|mut row| {
        if let Some(row) = row.as_object_mut() {
            row.entry("description").or_insert_with(|| "".into());
        }
        let mut entry: SkillEntry = serde_json::from_value(row).ok()?;
        entry.skill.description = super::github::short(&entry.skill.description, 2000);
        entry.skill.valid().then_some(entry)
    });
    Some(rows.collect())
}

impl Registry {
    pub(super) fn new(github: GitHub, bundled: Vec<SkillEntry>) -> Self {
        Self {
            github,
            bundled,
            index: Mutex::default(),
            known: Mutex::default(),
            crawls: Mutex::default(),
        }
    }

    pub(super) fn github(&self) -> &GitHub {
        &self.github
    }

    /// Where the runtime's own skill of that ID comes from.
    pub(super) fn bundled(&self, id: &str) -> Option<&SkillSourceRef> {
        let own = self.bundled.iter().find(|entry| entry.skill.id == id);
        own.map(|entry| &entry.skill.source)
    }

    async fn curated(&self) -> Entries {
        let cell = {
            let mut index = locked(&self.index);
            let young = index.take().filter(|read| read.at.elapsed() < INDEX_AGE);
            index.insert(young.unwrap_or_else(Read::new)).result.clone()
        };
        let read = cell.get_or_init(|| async {
            let read = self.github.index().await;
            let read = read.and_then(|bytes| {
                parse_index(&bytes).ok_or_else(|| "it is not a skills index".into())
            });
            match read {
                Ok(entries) => {
                    let entries = Arc::new(entries);
                    *locked(&self.known) = Some(entries.clone());
                    entries
                }
                Err(cause) => {
                    eprintln!("The skills index could not be read: {cause}");
                    let known = locked(&self.known).clone();
                    known.unwrap_or_else(|| Arc::new(parse_index(SEED).unwrap_or_default()))
                }
            }
        });
        read.await.clone()
    }

    /// A repository's skills, read once in a while, a failure too; `fresh`
    /// reads it again.
    async fn crawl(&self, repo: &SkillRepo, fresh: bool) -> Crawled {
        let key = (
            repo.repo.to_ascii_lowercase(),
            repo.reference.clone(),
            repo.path.clone(),
        );
        let cell = {
            let mut crawls = locked(&self.crawls);
            crawls.retain(|_, read| read.at.elapsed() < REPO_AGE);
            if fresh {
                crawls.remove(&key);
            }
            let read = crawls.entry(key).or_insert_with(Read::new);
            read.result.clone()
        };
        let read = cell.get_or_init(|| async { self.github.skills(repo).await.map(Arc::new) });
        read.await.clone()
    }

    /// An added repository's skills under its own IDs.
    async fn added(&self, source: &Source) -> Vec<SkillEntry> {
        let entries = self.crawl(&source.repo, false).await;
        let entries = entries.unwrap_or_default();
        let named = entries.iter().cloned().map(|mut entry| {
            entry.skill.id = format!("{}/{}", source.id, slug(&entry.skill.name));
            entry
        });
        named.collect()
    }

    /// The whole catalog, without the skill every agent gets anyway.
    pub(super) async fn catalog(&self, sources: &Sources) -> Vec<SkillEntry> {
        let curated = self.curated().await;
        let added = in_parts(&sources.sources, |source| self.added(source)).await;
        let mut seen = BTreeSet::new();
        let own = self.bundled.iter().chain(curated.iter()).cloned();
        own.chain(added.into_iter().flatten())
            .filter(|entry| {
                let (repo, path) = entry.skill.source.key();
                slug(&entry.skill.name) != CATE_CLI_SKILL
                    && !sources.leaves_out(&repo)
                    && seen.insert((repo, path.to_owned()))
            })
            .collect()
    }

    /// The added repositories, each with why it could not be read, if so.
    pub(super) async fn states(&self, sources: &Sources) -> Vec<SkillSource> {
        in_parts(&sources.sources, |source| async {
            SkillSource {
                repo: source.repo.clone(),
                error: self.crawl(&source.repo, false).await.err(),
            }
        })
        .await
    }

    /// What a repository holds, read now; adding it next does not read it
    /// again.
    pub(super) async fn preview(
        &self,
        repo: &SkillRepo,
        sources: &Sources,
    ) -> Result<SkillRepoPreview, String> {
        let entries = self.crawl(repo, true).await?;
        let catalog = self.catalog(sources).await;
        let known: BTreeSet<_> = catalog
            .iter()
            .map(|entry| entry.skill.source.key())
            .collect();
        let skills = entries.iter().map(|entry| SkillPreview {
            name: entry.skill.name.clone(),
            description: entry.skill.description.clone(),
            in_catalog: known.contains(&entry.skill.source.key()),
        });
        Ok(SkillRepoPreview {
            repo: repo.repo.clone(),
            stars: entries.first().and_then(|entry| entry.stars),
            skills: skills.collect(),
        })
    }

    /// Whether Cate brings the repository itself.
    pub(super) async fn is_cates(&self, repo: &str) -> bool {
        let curated = self.curated().await;
        let mut own = self.bundled.iter().chain(curated.iter());
        own.any(|entry| entry.skill.source.repo.eq_ignore_ascii_case(repo))
    }

    pub(super) fn refresh(&self) {
        *locked(&self.index) = None;
        locked(&self.crawls).clear();
    }
}
