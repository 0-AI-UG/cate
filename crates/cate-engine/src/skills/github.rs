//! Skills in GitHub repositories: which there are, and the files of one. Every
//! read is of one commit, and each file is checked against that commit's tree.

use super::{
    bundle::{Files, MAX_BUNDLE_BYTES, MAX_ENTRY_BYTES, MAX_FILE_BYTES},
    http::{DownloadError, read_body},
};
use cate_model::skills::{
    Frontmatter, SKILL_ENTRY, SkillEntry, SkillRepo, SkillSourceRef, SkillToInstall, valid_path,
};
use reqwest::{Client, Url, header::ACCEPT};
use serde::{Deserialize, de::DeserializeOwned};
use std::{future::Future, task::Poll, time::Duration};

const DEADLINE: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: usize = 5;
const MAX_INFO_BYTES: usize = 1024 * 1024;
const MAX_TREE_BYTES: usize = 32 * 1024 * 1024;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 200;
/// Skills one repository can bring.
const MAX_SKILLS: usize = 2000;
const READS_AT_ONCE: usize = 8;

/// The branch the skills-index workflow publishes to every day.
const INDEX: [&str; 4] = ["0-AI-UG", "cate", "skills-index", "skills-index.json"];

pub(super) struct GitHub {
    client: Client,
    api: Url,
    raw: Url,
}

#[derive(Deserialize)]
struct RepositoryInfo {
    #[serde(default)]
    stargazers_count: u64,
    #[serde(default)]
    default_branch: String,
    pushed_at: Option<String>,
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
    commit: CommitTree,
}

#[derive(Deserialize)]
struct CommitTree {
    tree: TreeName,
}

#[derive(Deserialize)]
struct TreeName {
    sha: String,
}

#[derive(Deserialize)]
struct Tree {
    #[serde(default)]
    truncated: bool,
    tree: Vec<Member>,
}

#[derive(Clone, Deserialize)]
struct Member {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<usize>,
    sha: String,
}

impl Member {
    fn is_file(&self) -> bool {
        self.kind == "blob" && matches!(self.mode.as_str(), "100644" | "100755")
    }
}

fn append(base: &Url, parts: impl IntoIterator<Item = impl AsRef<str>>) -> Url {
    let mut url = base.clone();
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().extend(parts);
    }
    url
}

fn split(repo: &str) -> [&str; 2] {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    [owner, name]
}

/// Why GitHub refused, for the person who named the repository.
fn refusal(repo: &str, cause: DownloadError) -> String {
    match cause {
        DownloadError::Status(status) if status.as_u16() == 404 || status.as_u16() == 422 => {
            format!("GitHub has no {repo}, or no such branch in it, or it is private.")
        }
        DownloadError::RateLimited => {
            "GitHub answers no more requests for now. Try again later.".into()
        }
        DownloadError::Status(status) if status.as_u16() == 403 => {
            "GitHub answers no more requests for now. Try again later.".into()
        }
        DownloadError::Status(status) => {
            format!("GitHub answered {} for {repo}.", status.as_u16())
        }
        DownloadError::Unavailable => "GitHub could not be reached.".into(),
        DownloadError::TooLarge => format!("{repo} is too large."),
    }
}

impl GitHub {
    pub(super) fn new() -> Option<Self> {
        Self::at(
            "https://api.github.com/",
            "https://raw.githubusercontent.com/",
            true,
        )
    }

    /// A stand-in on this machine, for tests.
    pub(super) fn local(port: u16) -> Option<Self> {
        let host = format!("http://127.0.0.1:{port}");
        Self::at(&format!("{host}/api/"), &format!("{host}/raw/"), false)
    }

    fn at(api: &str, raw: &str, https: bool) -> Option<Self> {
        // GitHub answers for a renamed repository from its new address. Another
        // host never gets the request.
        let same_host = reqwest::redirect::Policy::custom(|attempt| {
            let first = attempt.previous().first();
            let stays = first.is_some_and(|first| first.origin() == attempt.url().origin());
            if stays && attempt.previous().len() <= MAX_REDIRECTS {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        Some(Self {
            client: Client::builder()
                .https_only(https)
                .no_proxy()
                .redirect(same_host)
                .timeout(DEADLINE)
                .user_agent("Cate-skills")
                .build()
                .ok()?,
            api: Url::parse(api).ok()?,
            raw: Url::parse(raw).ok()?,
        })
    }

    async fn read(&self, url: Url, limit: usize) -> Result<Vec<u8>, DownloadError> {
        let request = self.client.get(url).header(ACCEPT, "application/json, */*");
        let response = request
            .send()
            .await
            .map_err(|_| DownloadError::Unavailable)?;
        read_body(response, limit).await
    }

    async fn api<T: DeserializeOwned>(
        &self,
        repo: &str,
        route: &[&str],
        query: &[(&str, &str)],
        limit: usize,
    ) -> Result<T, String> {
        let base = append(&self.api, ["repos"]);
        let mut url = append(&append(&base, split(repo)), route);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let read = self.read(url, limit).await;
        let bytes = read.map_err(|cause| refusal(repo, cause))?;
        serde_json::from_slice(&bytes)
            .map_err(|_| format!("GitHub's answer for {repo} could not be read."))
    }

    /// The commit `reference` names and every file in it.
    async fn tree(&self, repo: &str, reference: &str) -> Result<(String, Tree), String> {
        let reference = if reference.is_empty() {
            "HEAD"
        } else {
            reference
        };
        let one = [("per_page", "1")];
        let commit: Commit = self
            .api(repo, &["commits", reference], &one, MAX_INFO_BYTES)
            .await?;
        let named = |sha: &str| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
        let tree = &commit.commit.tree.sha;
        if !named(&commit.sha) || !named(tree) {
            return Err(format!("GitHub's answer for {repo} could not be read."));
        }
        let all = [("recursive", "1")];
        let route = ["git", "trees", tree];
        let tree = self.api(repo, &route, &all, MAX_TREE_BYTES).await?;
        Ok((commit.sha, tree))
    }

    /// One file of a commit, checked against its entry in the tree.
    async fn file(&self, repo: &str, commit: &str, member: &Member) -> Result<Vec<u8>, String> {
        let base = append(&append(&self.raw, split(repo)), [commit]);
        let url = append(&base, member.path.split('/'));
        let read = self.read(url, member.size.unwrap_or(MAX_FILE_BYTES)).await;
        let bytes = read.map_err(|cause| refusal(repo, cause))?;
        let id = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, &bytes);
        if !id.is_ok_and(|id| id.to_string().eq_ignore_ascii_case(&member.sha)) {
            return Err(format!("{} in {repo} arrived damaged.", member.path));
        }
        Ok(bytes)
    }

    /// Every skill of a repository, as catalog entries without an ID.
    pub(super) async fn skills(&self, source: &SkillRepo) -> Result<Vec<SkillEntry>, String> {
        let repo = &source.repo;
        let info: RepositoryInfo = self.api(repo, &[], &[], MAX_INFO_BYTES).await?;
        // Installing a skill again takes the branch as it is then.
        let reference = source.reference.as_ref().unwrap_or(&info.default_branch);
        let (commit, tree) = self.tree(repo, reference).await?;
        let below = source.path.as_deref().map(|path| format!("{path}/"));
        let entries = tree.tree.into_iter().filter_map(|member| {
            let path = member.path.strip_suffix(SKILL_ENTRY)?;
            let folder = path.strip_suffix('/').or(path.is_empty().then_some(""))?;
            let inside = below.as_ref().is_none_or(|below| path.starts_with(below));
            let folder = folder.to_owned();
            (member.is_file() && inside && (folder.is_empty() || valid_path(&folder)))
                .then_some((folder, member))
        });
        let entries: Vec<_> = entries.take(MAX_SKILLS).collect();
        let read = |(folder, member): (String, Member)| {
            let (commit, info) = (&commit, &info);
            async move {
                // One that cannot be read keeps the name its folder gives.
                let small = member.size.is_none_or(|size| size <= MAX_ENTRY_BYTES);
                let text = match small {
                    true => self.file(repo, commit, &member).await.unwrap_or_default(),
                    false => Vec::new(),
                };
                let read = Frontmatter::parse(&String::from_utf8_lossy(&text));
                let last = folder.rsplit('/').next().unwrap_or_default();
                let fallback = if last.is_empty() {
                    split(repo)[1]
                } else {
                    last
                };
                SkillEntry {
                    skill: SkillToInstall {
                        id: String::new(),
                        name: short(read.name().unwrap_or(fallback), 200),
                        description: short(&read.description(), 2000),
                        source: SkillSourceRef {
                            repo: repo.clone(),
                            reference: reference.clone(),
                            path: folder,
                        },
                    },
                    stars: Some(info.stargazers_count),
                    updated_at: info.pushed_at.clone(),
                    first_party: false,
                }
            }
        };
        Ok(in_parts(entries, read).await)
    }

    /// All files of one skill, for installing. A link, a submodule or too much
    /// of anything refuses the whole skill.
    pub(super) async fn files(&self, source: &SkillSourceRef) -> Result<Files, String> {
        let repo = &source.repo;
        let (commit, tree) = self.tree(repo, &source.reference).await?;
        if tree.truncated {
            return Err(format!("{repo} is too large."));
        }
        let below = match source.path.as_str() {
            "" => String::new(),
            path => format!("{path}/"),
        };
        let mut size = 0;
        let mut members = Vec::new();
        for member in tree.tree {
            let Some(path) = member.path.strip_prefix(&below) else {
                continue;
            };
            if member.kind == "tree" {
                continue;
            }
            if !member.is_file() {
                return Err(format!(
                    "The skill has a link in it, {path}. Cate installs none."
                ));
            }
            if !valid_path(path) {
                return Err(format!("The skill has an unsafe file name, {path:?}."));
            }
            let bytes = member.size.unwrap_or(MAX_FILE_BYTES);
            size += bytes;
            if bytes > MAX_FILE_BYTES || size > MAX_BUNDLE_BYTES || members.len() == MAX_FILES {
                return Err("The skill is too large.".into());
            }
            members.push((path.to_owned(), member));
        }
        if !members.iter().any(|(path, _)| path == SKILL_ENTRY) {
            return Err("No SKILL.md found in skill source".into());
        }
        let commit = &commit;
        let read = |(path, member): (String, Member)| async move {
            let bytes = self.file(repo, commit, &member).await?;
            Ok::<_, String>((path, bytes))
        };
        in_parts(members, read).await.into_iter().collect()
    }

    /// The published index.
    pub(super) async fn index(&self) -> Result<Vec<u8>, String> {
        let read = self.read(append(&self.raw, INDEX), MAX_INDEX_BYTES).await;
        read.map_err(|cause| refusal("0-AI-UG/cate", cause))
    }
}

/// `work` on every item in order, a few at once.
pub(super) async fn in_parts<I, T, F: Future<Output = T>>(
    items: impl IntoIterator<Item = I>,
    work: impl Fn(I) -> F,
) -> Vec<T> {
    let mut done = Vec::new();
    let mut items = items.into_iter();
    loop {
        let part: Vec<_> = items.by_ref().take(READS_AT_ONCE).collect();
        if part.is_empty() {
            return done;
        }
        let mut running: Vec<_> = part
            .into_iter()
            .map(|item| (Box::pin(work(item)), None))
            .collect();
        std::future::poll_fn(|context| {
            let mut left = false;
            for (future, result) in &mut running {
                if result.is_none() {
                    match future.as_mut().poll(context) {
                        Poll::Ready(value) => *result = Some(value),
                        Poll::Pending => left = true,
                    }
                }
            }
            if left { Poll::Pending } else { Poll::Ready(()) }
        })
        .await;
        done.extend(running.into_iter().filter_map(|(_, result)| result));
    }
}

pub(super) fn short(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}
