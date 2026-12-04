use super::{BundledSkills, http, preview::PreviewReads};
use cate_protocol::{Reply, RpcError, RpcErrorCode, skill_rpc as rpc};
use reqwest::Url;
use serde::Deserialize;
use std::{collections::BTreeMap, future::Future, sync::Arc};
use tokio::sync::Mutex;

const MAX_COMMIT_BYTES: usize = 1024 * 1024;
const MAX_TREE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SKILLS_PER_SOURCE: usize = 128;
pub(super) const ID_PREFIX: &str = "registered-";

pub(super) fn source_id(id: &str) -> Option<&str> {
    id.strip_prefix(ID_PREFIX)?
        .split_once('/')
        .map(|(id, _)| id)
}

#[derive(Default)]
pub(super) struct RegisteredCatalog {
    pub(super) snapshots: Arc<Mutex<BTreeMap<String, Vec<rpc::SkillCatalogEntry>>>>,
    refresh: Mutex<()>,
}

impl BundledSkills {
    pub(super) async fn refresh_source(
        &self,
        trust: &crate::TrustHandle,
        request: rpc::RefreshSkillSource,
    ) -> Result<u32, RpcError> {
        let _refresh = self.registered.refresh.try_lock().map_err(|_| {
            failure(
                RpcErrorCode::ResourceExhausted,
                "a skill source refresh is already in progress",
            )
        })?;
        let source = trust.registered_skill_source(request.id).await?;
        let entries =
            discover(&source, |url, limit| read_bytes(&self.previews, url, limit)).await?;
        let count = entries.len() as u32;
        let mut snapshots = self.registered.snapshots.lock().await;
        if trust.registered_skill_source(source.id.clone()).await? != source {
            return Err(failure(
                RpcErrorCode::Conflict,
                "skill source registration changed during refresh",
            ));
        }
        snapshots.insert(source.id.to_ascii_lowercase(), entries);
        Ok(count)
    }

    pub(super) async fn remove_source(
        &self,
        trust: &crate::TrustHandle,
        request: rpc::RemoveSkillSource,
    ) -> Reply {
        let key = request.id.to_ascii_lowercase();
        // Invalidate during the worker's removal even when the caller disconnects.
        let mut snapshots = self.registered.snapshots.clone().lock_owned().await;
        trust
            .skill_sources(rpc::Call::RemoveSource(request), move |reply| {
                retire_removed_snapshot(&mut snapshots, &key, reply);
            })
            .await
    }
}

fn retire_removed_snapshot(
    snapshots: &mut BTreeMap<String, Vec<rpc::SkillCatalogEntry>>,
    key: &str,
    reply: &Reply,
) {
    // Source removal can publish its new registry before directory sync fails.
    // Retire the selection while preserving the worker's unconfirmed reply.
    if matches!(
        reply,
        Reply::Ok(_)
            | Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                ..
            })
    ) {
        snapshots.remove(key);
    }
}

pub(super) fn revision<'a>(
    curated: &str,
    snapshots: impl Iterator<Item = &'a Vec<rpc::SkillCatalogEntry>>,
) -> String {
    let mut data = String::from(curated);
    for entry in snapshots.filter_map(|entries| entries.first()) {
        if let Some(commit) = entry
            .source
            .as_ref()
            .and_then(|source| source.reference.as_ref())
        {
            data.push('/');
            data.push_str(&entry.id);
            data.push('/');
            data.push_str(commit);
        }
    }
    if data.len() == curated.len() {
        curated.to_owned()
    } else {
        cate_foundation::sha256_hex(data.as_bytes())
    }
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
    commit: CommitMetadata,
}

#[derive(Deserialize)]
struct CommitMetadata {
    tree: TreeIdentity,
}

#[derive(Deserialize)]
struct TreeIdentity {
    sha: String,
}

#[derive(Deserialize)]
pub(super) struct Tree {
    sha: String,
    pub(super) truncated: bool,
    pub(super) tree: Vec<TreeEntry>,
}

#[derive(Deserialize)]
pub(super) struct TreeEntry {
    pub(super) path: String,
    mode: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) size: Option<usize>,
    pub(super) sha: Option<String>,
}

impl TreeEntry {
    pub(super) fn is_regular_file(&self) -> bool {
        self.kind == "blob" && matches!(self.mode.as_str(), "100644" | "100755")
    }
}

async fn discover<F>(
    source: &rpc::SkillSource,
    read: impl FnMut(Url, usize) -> F,
) -> Result<Vec<rpc::SkillCatalogEntry>, RpcError>
where
    F: Future<Output = Result<Vec<u8>, RpcError>> + Send,
{
    let (commit, tree) = resolve_tree(&source.spec(), read).await?;
    entries(source, &commit, tree)
}

pub(super) async fn resolve_tree<F>(
    source: &rpc::SkillSourceSpec,
    mut read: impl FnMut(Url, usize) -> F,
) -> Result<(String, Tree), RpcError>
where
    F: Future<Output = Result<Vec<u8>, RpcError>> + Send,
{
    let repository = http::github_repo_url(&source.repo).ok_or_else(invalid)?;
    let mut url = repository.clone();
    url.path_segments_mut()
        .map_err(|()| invalid())?
        .extend(["commits", source.reference.as_deref().unwrap_or("HEAD")]);
    url.query_pairs_mut().append_pair("per_page", "1");
    let commit: Commit =
        serde_json::from_slice(&read(url, MAX_COMMIT_BYTES).await?).map_err(|_| invalid())?;
    if !valid_oid(&commit.sha)
        || !valid_oid(&commit.commit.tree.sha)
        || source.reference.as_deref().is_some_and(|reference| {
            valid_oid(reference) && !reference.eq_ignore_ascii_case(&commit.sha)
        })
    {
        return Err(invalid());
    }

    let mut url = repository;
    url.path_segments_mut().map_err(|()| invalid())?.extend([
        "git",
        "trees",
        &commit.commit.tree.sha,
    ]);
    url.query_pairs_mut().append_pair("recursive", "1");
    let tree: Tree =
        serde_json::from_slice(&read(url, MAX_TREE_BYTES).await?).map_err(|_| invalid())?;
    if !tree.sha.eq_ignore_ascii_case(&commit.commit.tree.sha) {
        return Err(invalid());
    }
    Ok((commit.sha, tree))
}

pub(super) async fn read_bytes(
    reads: &PreviewReads,
    url: Url,
    limit: usize,
) -> Result<Vec<u8>, RpcError> {
    reads
        .download(url, |url| async move {
            let response = http::github_get(url, "application/vnd.github+json").await?;
            http::read_body(response, limit).await
        })
        .await
}

pub(super) fn valid_oid(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn proves_legacy_path(
    registration: &rpc::SkillSource,
    source: &rpc::SkillSourceSpec,
    commit: &str,
    tree: &Tree,
) -> bool {
    if tree.truncated
        || registration.repo != source.repo
        || !registration
            .reference
            .as_deref()
            .is_some_and(|reference| valid_oid(reference) && reference.eq_ignore_ascii_case(commit))
    {
        return false;
    }
    // Legacy IDs used the source UUID and the skill's display slug, without its
    // repository path. Count even symlink blobs, which the old crawler admitted.
    let mut directories = tree.tree.iter().filter_map(|item| {
        let (directory, file) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
        (item.kind == "blob"
            && file == "SKILL.md"
            && within_scope(directory, registration.path.as_deref()))
        .then_some(directory)
    });
    directories.next() == Some(source.path.as_deref().unwrap_or_default())
        && directories.next().is_none()
}

fn within_scope(directory: &str, base: Option<&str>) -> bool {
    base.is_none_or(|base| {
        directory == base
            || directory
                .strip_prefix(base)
                .is_some_and(|tail| tail.starts_with('/'))
    })
}

fn entries(
    source: &rpc::SkillSource,
    commit: &str,
    tree: Tree,
) -> Result<Vec<rpc::SkillCatalogEntry>, RpcError> {
    if tree.truncated {
        return Err(failure(
            RpcErrorCode::ResourceExhausted,
            "GitHub returned an incomplete skill repository tree",
        ));
    }
    let mut entries = BTreeMap::new();
    for item in tree.tree {
        if !item.is_regular_file() {
            continue;
        }
        let (directory, file) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
        if file != "SKILL.md" || !within_scope(directory, source.path.as_deref()) {
            continue;
        }
        let spec = rpc::SkillSourceSpec {
            repo: source.repo.clone(),
            reference: Some(commit.to_owned()),
            path: (!directory.is_empty()).then(|| directory.to_owned()),
        }
        .normalized()
        .ok_or_else(invalid)?;
        let name = directory
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .or_else(|| source.repo.split_once('/').map(|(_, repo)| repo))
            .ok_or_else(invalid)?;
        if !rpc::bounded_text(name, 256) || item.path.starts_with('/') {
            return Err(invalid());
        }
        let digest = cate_foundation::sha256_hex(directory.as_bytes());
        let id = format!("{ID_PREFIX}{}/{digest}", source.id.to_ascii_lowercase());
        let entry = rpc::SkillCatalogEntry {
            id: id.clone(),
            name: name.to_owned(),
            origin: rpc::SkillCatalogOrigin::Registered,
            source: Some(spec),
            stars: None,
            updated_at: None,
        };
        if entries.insert(id, entry).is_some() {
            return Err(invalid());
        }
        if entries.len() > MAX_SKILLS_PER_SOURCE {
            return Err(failure(
                RpcErrorCode::ResourceExhausted,
                "skill source exceeds its skill limit",
            ));
        }
    }
    Ok(entries.into_values().collect())
}

fn invalid() -> RpcError {
    failure(
        RpcErrorCode::Internal,
        "invalid GitHub skill repository data",
    )
}

fn failure(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod phase2_skill_registry;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolved_tree_must_identify_the_tree_named_by_the_commit() {
        let source = rpc::SkillSourceSpec {
            repo: "example/fixture".into(),
            reference: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            path: None,
        };
        let mut requests = Vec::new();
        let result = resolve_tree(&source, |url, limit| {
            requests.push(url);
            let body = if limit == MAX_COMMIT_BYTES {
                br#"{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","commit":{"tree":{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}}"#.as_slice()
            } else {
                br#"{"sha":"cccccccccccccccccccccccccccccccccccccccc","truncated":false,"tree":[]}"#
            };
            std::future::ready(Ok(body.to_vec()))
        })
        .await;
        assert_eq!(requests.len(), 2);
        assert!(matches!(result, Err(error) if error.code == RpcErrorCode::Internal));
    }

    #[test]
    fn legacy_path_requires_one_marker_at_the_registration_commit() {
        const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let registration = rpc::SkillSource {
            id: "b0c971d3-566d-4fa0-8f32-f7053de9a7ec".into(),
            repo: "example/fixture".into(),
            reference: Some(COMMIT.into()),
            path: Some("skills".into()),
        };
        let source = rpc::SkillSourceSpec {
            path: Some("skills/alpha".into()),
            ..registration.spec()
        };
        let marker = |path: &str, mode: &str| TreeEntry {
            path: path.into(),
            mode: mode.into(),
            kind: "blob".into(),
            size: None,
            sha: None,
        };
        let mut tree = Tree {
            sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            truncated: false,
            tree: vec![
                marker("skills/alpha/SKILL.md", "100644"),
                marker("skills-other/alpha/SKILL.md", "100644"),
            ],
        };
        assert!(proves_legacy_path(&registration, &source, COMMIT, &tree));
        assert!(!proves_legacy_path(
            &rpc::SkillSource {
                reference: Some("main".into()),
                ..registration.clone()
            },
            &source,
            COMMIT,
            &tree,
        ));
        assert!(!proves_legacy_path(
            &registration,
            &source,
            &tree.sha,
            &tree
        ));
        tree.truncated = true;
        assert!(!proves_legacy_path(&registration, &source, COMMIT, &tree));
        tree.truncated = false;
        tree.tree.push(marker("skills/beta/SKILL.md", "120000"));
        assert!(!proves_legacy_path(&registration, &source, COMMIT, &tree));
    }

    #[tokio::test]
    async fn registered_skills_use_the_resolved_commit_and_change_catalog_cursors() {
        let catalog = BundledSkills::open(None).await.unwrap();
        let request = rpc::SkillCatalogRequest {
            query: None,
            after: None,
        };
        let original = catalog.catalog_page(request.clone()).await.unwrap();
        let source = rpc::SkillSource {
            id: "b0c971d3-566d-4fa0-8f32-f7053de9a7ec".into(),
            repo: "example/fixture".into(),
            reference: Some("release/stable".into()),
            path: Some("skills".into()),
        };
        let mut requests = Vec::new();
        let discovered = discover(&source, |url, limit| {
            requests.push(url.to_string());
            let json = if limit == MAX_COMMIT_BYTES {
                r#"{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","commit":{"tree":{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}}"#
            } else {
                r#"{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","truncated":false,"tree":[
                    {"path":"SKILL.md","mode":"100644","type":"blob"},
                    {"path":"skills/alpha/SKILL.md","mode":"100644","type":"blob"},
                    {"path":"skills/beta/alpha/SKILL.md","mode":"100755","type":"blob"},
                    {"path":"skills/link/SKILL.md","mode":"120000","type":"blob"},
                    {"path":"skills-other/alpha/SKILL.md","mode":"100644","type":"blob"}
                ]}"#
            };
            std::future::ready(Ok(json.as_bytes().to_vec()))
        }).await.unwrap();
        assert_eq!(
            requests,
            [
                "https://api.github.com/repos/example/fixture/commits/release%2Fstable?per_page=1",
                "https://api.github.com/repos/example/fixture/git/trees/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb?recursive=1",
            ]
        );
        assert_eq!(discovered.len(), 2);
        assert_ne!(discovered[0].id, discovered[1].id);
        let next_commit = "cccccccccccccccccccccccccccccccccccccccc";
        let refreshed = discover(&source, |_, limit| {
            let body = if limit == MAX_COMMIT_BYTES {
                format!(r#"{{"sha":"{next_commit}","commit":{{"tree":{{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}}}}}"#)
            } else {
                r#"{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","truncated":false,"tree":[
                    {"path":"skills/alpha/SKILL.md","mode":"100644","type":"blob"},
                    {"path":"skills/beta/alpha/SKILL.md","mode":"100755","type":"blob"}
                ]}"#.into()
            };
            std::future::ready(Ok(body.into_bytes()))
        }).await.unwrap();
        assert_eq!(refreshed.len(), discovered.len());
        for (first, second) in discovered.iter().zip(refreshed.iter()) {
            assert_eq!(first.id, second.id);
            assert_eq!(
                second.source.as_ref().unwrap().reference.as_deref(),
                Some(next_commit)
            );
        }
        let id = discovered[0].id.clone();
        catalog
            .registered
            .snapshots
            .lock()
            .await
            .insert(source.id.clone(), discovered);
        let (origin, spec) = catalog.remote_source(&id).await.unwrap();
        assert_eq!(origin, rpc::SkillCatalogOrigin::Registered);
        assert_eq!(
            spec.reference.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            catalog
                .catalog_page(rpc::SkillCatalogRequest {
                    query: Some("EXAMPLE/FIXTURE".into()),
                    after: None,
                })
                .await
                .unwrap()
                .skills
                .len(),
            2,
        );
        assert_eq!(
            catalog
                .catalog_page(rpc::SkillCatalogRequest {
                    after: original.next,
                    ..request
                })
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::Conflict,
        );
        catalog.registered.snapshots.lock().await.remove(&source.id);
        assert!(catalog.remote_source(&id).await.is_none());
        assert_eq!(
            entries(
                &source,
                "unused",
                Tree {
                    sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                    truncated: true,
                    tree: Vec::new()
                }
            )
            .unwrap_err()
            .code,
            RpcErrorCode::ResourceExhausted,
        );
    }

    #[tokio::test]
    async fn removal_rpc_retires_an_in_flight_registered_preview() {
        use cate_protocol::RpcMethod;
        use cate_transport::RpcRequest;
        use std::{fs, path::Path};

        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = Arc::new(config.acquire_local_endpoint().unwrap())
            .open_trust(crate::workspace::SettingsView::defaults())
            .await
            .unwrap();
        let trust = owner.handle();
        let catalog = Arc::new(BundledSkills::open(None).await.unwrap());
        let spec = rpc::SkillSourceSpec {
            repo: "example/fixture".into(),
            reference: Some("a".repeat(40)),
            path: None,
        };
        let Reply::Ok(added) = catalog
            .call(
                &trust,
                RpcRequest {
                    id: 1,
                    method: rpc::ADD_SOURCE,
                    params: serde_json::to_value(&spec).unwrap(),
                },
            )
            .await
        else {
            panic!("could not register the skill source");
        };
        let source = rpc::AddSource::decode_output(added).unwrap();
        let tree = serde_json::from_value(serde_json::json!({
            "sha": "b".repeat(40),
            "truncated": false,
            "tree": [{"path": "skills/fixture/SKILL.md", "type": "blob", "mode": "100644"}],
        }))
        .unwrap();
        let snapshot = entries(&source, source.reference.as_deref().unwrap(), tree).unwrap();
        let id = snapshot[0].id.clone();
        catalog
            .registered
            .snapshots
            .lock()
            .await
            .insert(source.id.clone(), snapshot);

        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, resume) = tokio::sync::oneshot::channel();
        let preview = catalog.preview_with(rpc::SkillPreviewRequest { id }, |_| async {
            started.send(()).unwrap();
            resume.await.unwrap();
            Ok(b"# Retired Markdown".to_vec())
        });
        let remove = async {
            ready.await.unwrap();
            let request = rpc::RemoveSkillSource {
                id: source.id.to_ascii_uppercase(),
            };
            let reply = catalog
                .call(
                    &trust,
                    RpcRequest {
                        id: 2,
                        method: rpc::REMOVE_SOURCE,
                        params: serde_json::to_value(request).unwrap(),
                    },
                )
                .await;
            release.send(()).unwrap();
            reply
        };
        let (result, reply) = tokio::join!(preview, remove);
        let Reply::Ok(removed) = reply else {
            panic!("could not remove the skill source: {reply:?}");
        };
        assert!(rpc::RemoveSource::decode_output(removed).unwrap());
        assert_eq!(result.unwrap_err().code, RpcErrorCode::Gone);
    }

    #[tokio::test]
    async fn uncertain_source_removal_retires_an_in_flight_preview() {
        const SOURCE: &str = "b0c971d3-566d-4fa0-8f32-f7053de9a7ec";
        let catalog = BundledSkills::open(None).await.unwrap();
        let id = format!("registered-{SOURCE}/{}", "1".repeat(64));
        let entry = rpc::SkillCatalogEntry {
            id: id.clone(),
            name: "Fixture".into(),
            origin: rpc::SkillCatalogOrigin::Registered,
            source: Some(rpc::SkillSourceSpec {
                repo: "example/fixture".into(),
                reference: Some("a".repeat(40)),
                path: Some("skills/example".into()),
            }),
            stars: None,
            updated_at: None,
        };
        {
            let mut snapshots = catalog.registered.snapshots.lock().await;
            snapshots.insert(SOURCE.into(), vec![entry]);
            let conflict = Reply::Error(failure(
                RpcErrorCode::Conflict,
                "workspace skill source registry could not be verified",
            ));
            retire_removed_snapshot(&mut snapshots, SOURCE, &conflict);
            assert!(snapshots.contains_key(SOURCE));
        }

        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, resume) = tokio::sync::oneshot::channel();
        let preview =
            catalog.preview_with(rpc::SkillPreviewRequest { id: id.clone() }, |_| async {
                started.send(()).unwrap();
                resume.await.unwrap();
                Ok(b"# Retired Markdown".to_vec())
            });
        let remove = async {
            ready.await.unwrap();
            let mut snapshots = catalog.registered.snapshots.lock().await;
            let uncertain = Reply::Error(failure(
                RpcErrorCode::Internal,
                "skill source publication could not be confirmed",
            ));
            retire_removed_snapshot(&mut snapshots, SOURCE, &uncertain);
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(preview, remove);
        assert_eq!(result.unwrap_err().code, RpcErrorCode::Gone);
        assert!(catalog.remote_source(&id).await.is_none());
    }
}
