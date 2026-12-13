use super::{
    BundledSkills, Publication, SKILL_RECORD, http, installation_error, legacy,
    managed_member_path, mirror, publish_bundle, read_ownership, registered, skill_name,
};
use cate_foundation::ConfinedFileWriter;
use cate_protocol::{RpcError, RpcErrorCode, skill_rpc as rpc};
use reqwest::Url;
use std::{collections::BTreeMap, future::Future, path::Path, time::Duration};

const NETWORK_DEADLINE: Duration = Duration::from_secs(45);
const MAX_FILES: usize = 200;
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_BUNDLE_BYTES: usize = 16 * 1024 * 1024;

impl BundledSkills {
    pub(super) async fn install_catalog(
        &self,
        trust: &crate::TrustHandle,
        request: rpc::CatalogSkillTarget,
        update: bool,
    ) -> Result<rpc::CatalogSkillInstallation, RpcError> {
        self.install_catalog_with(trust, request, update, |source, registration| async move {
            self.fetch_bundle(&source, registration.as_ref()).await
        })
        .await
    }

    async fn install_catalog_with<F: Future<Output = Result<FetchedBundle, RpcError>>>(
        &self,
        trust: &crate::TrustHandle,
        request: rpc::CatalogSkillTarget,
        update: bool,
        fetch: impl FnOnce(rpc::SkillSourceSpec, Option<rpc::SkillSource>) -> F,
    ) -> Result<rpc::CatalogSkillInstallation, RpcError> {
        // Resolve and download without holding the trust worker or a filesystem permit.
        trust.write_project_skill(false, |_, _| Ok(())).await?;
        let _install = self.external_install.try_lock().map_err(|_| {
            error(
                RpcErrorCode::ResourceExhausted,
                "a catalog skill installation is already in progress",
            )
        })?;
        let (origin, source) = self
            .remote_source(&request.id)
            .await
            .ok_or_else(|| error(RpcErrorCode::Gone, "public catalog skill is unavailable"))?;
        let registration = match registered::source_id(&request.id) {
            Some(id) => Some(trust.registered_skill_source(id.to_owned()).await?),
            None => None,
        };
        let download = tokio::time::timeout(
            NETWORK_DEADLINE,
            fetch(source.clone(), registration.clone()),
        )
        .await;
        let (registered, curated) = if let Some(registration) = &registration {
            // Hold the snapshot through the trust worker's publication, including
            // when that worker outlives its RPC caller. Removal and refresh use
            // this same lock before changing the selected entry.
            let snapshot = self.registered.snapshots.clone().lock_owned().await;
            let current = snapshot
                .get(&registration.id.to_ascii_lowercase())
                .is_some_and(|entries| {
                    entries.iter().any(|entry| {
                        entry.id == request.id && entry.source.as_ref() == Some(&source)
                    })
                });
            if !current {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "registered skill changed during download",
                ));
            }
            (Some(snapshot), None)
        } else {
            // Refresh may replace the catalog while the bundle downloads. Hold
            // the revalidated source until the trust worker publishes the bundle.
            (
                None,
                Some(self.pin_curated_source(&request.id, &source).await?),
            )
        };
        let FetchedBundle {
            commit,
            files,
            proves_legacy_path,
        } = download
            .map_err(|_| error(RpcErrorCode::Internal, "catalog skill download timed out"))??;
        let directory = directory_name(&source, &files)?;
        let legacy_id = match origin {
            rpc::SkillCatalogOrigin::Curated => Some(request.id.clone()),
            rpc::SkillCatalogOrigin::Registered if proves_legacy_path => registration
                .as_ref()
                .map(|registration| format!("{}/{directory}", registration.id)),
            _ => None,
        };
        let changed = self.catalog_mirrors_changed.clone();
        let storage = trust.skill_state_directory().to_owned();
        trust
            .write_project_skill(false, move |root, writer| {
                let target = rpc::InstalledCatalogSkill {
                    id: request.id.clone(),
                    provider: request.provider,
                    directory,
                };
                let reinstall =
                    mirror::catalog::prepare_reinstall(&writer, &target, &commit, &files)?;
                let installed = rpc::CatalogInstallationTarget::External(target.clone());
                let managed = mirror::catalog::managed(&writer, &request.id, request.provider)?;
                // A skill renamed at its source moves: there is nothing to
                // update in the new directory yet.
                let moves = !managed.is_empty() && !managed.contains(&installed);
                let published = publish_catalog(
                    &writer,
                    &request,
                    &target.directory,
                    &commit,
                    &files,
                    legacy_id.as_deref(),
                    update && !moves,
                )?;
                retire_others(root, &storage, &writer, managed, &installed)?;
                changed.notify_one();
                drop((registered, curated));
                drop(files);
                let entry = format!(
                    "{}/{}/SKILL.md",
                    request.provider.definition().project_skills,
                    target.directory,
                );
                if let Some(version) = reinstall {
                    mirror::catalog::clear_removal(&writer, &target, version)?;
                }
                mirror::reconcile_catalog(root, &writer, &target);
                Ok(rpc::CatalogSkillInstallation {
                    target,
                    commit,
                    entry,
                    reused: !published,
                })
            })
            .await
    }

    pub(super) async fn remove_catalog(
        &self,
        trust: &crate::TrustHandle,
        request: rpc::InstalledCatalogSkill,
    ) -> Result<rpc::BundledSkillRemoval, RpcError> {
        let storage = trust.skill_state_directory().to_owned();
        let changed = self.catalog_mirrors_changed.clone();
        trust
            .write_project_skill(false, move |root, writer| {
                let removed = remove(&writer, &request);
                changed.notify_one();
                let removed = removed?;
                mirror::reconcile_catalog_removals(root, &storage, &writer, &[request]);
                Ok(removed)
            })
            .await
    }

    async fn fetch_bundle(
        &self,
        source: &rpc::SkillSourceSpec,
        registration: Option<&rpc::SkillSource>,
    ) -> Result<FetchedBundle, RpcError> {
        let (commit, tree) = registered::resolve_tree(source, |url, limit| {
            registered::read_bytes(&self.previews, url, limit)
        })
        .await?;
        let proves_legacy_path = registration.is_some_and(|registration| {
            registered::proves_legacy_path(registration, source, &commit, &tree)
        });
        let client = http::client().map_err(|_| invalid_bundle())?;
        let files = fetch_bundle_files(source, &commit, tree, |url, size| {
            let client = &client;
            self.previews.download(url, move |url| async move {
                let response = client
                    .get(url)
                    .send()
                    .await
                    .map_err(|_| http::DownloadError::Unavailable)?;
                http::read_body(response, size).await
            })
        })
        .await?;
        Ok(FetchedBundle {
            commit,
            files,
            proves_legacy_path,
        })
    }
}

struct FetchedBundle {
    commit: String,
    files: BTreeMap<String, Vec<u8>>,
    proves_legacy_path: bool,
}

async fn fetch_bundle_files<F>(
    source: &rpc::SkillSourceSpec,
    commit: &str,
    tree: registered::Tree,
    mut read: impl FnMut(Url, usize) -> F,
) -> Result<BTreeMap<String, Vec<u8>>, RpcError>
where
    F: Future<Output = Result<Vec<u8>, RpcError>>,
{
    let members = bundle_members(tree, source.path.as_deref())?;
    let mut files = BTreeMap::new();
    for (path, member) in members {
        let url = raw_url(source, commit, &path).ok_or_else(invalid_bundle)?;
        let bytes = read(url, member.size).await?;
        if bytes.len() != member.size {
            return Err(invalid_bundle());
        }
        let actual = gix::objs::compute_hash(member.id.kind(), gix::objs::Kind::Blob, &bytes)
            .map_err(|_| invalid_bundle())?;
        if actual != member.id {
            return Err(invalid_bundle());
        }
        files.insert(path, bytes);
    }
    Ok(files)
}

#[derive(Debug)]
struct BundleMember {
    size: usize,
    id: gix::hash::ObjectId,
}

fn bundle_members(
    tree: registered::Tree,
    directory: Option<&str>,
) -> Result<BTreeMap<String, BundleMember>, RpcError> {
    if tree.truncated {
        return Err(error(
            RpcErrorCode::ResourceExhausted,
            "GitHub returned an incomplete skill repository tree",
        ));
    }
    let prefix = directory.map(|directory| format!("{directory}/"));
    let mut members = BTreeMap::new();
    let mut bytes = 0;
    for item in tree.tree {
        let path = match &prefix {
            Some(prefix) => match item.path.strip_prefix(prefix) {
                Some(path) => path,
                None => continue,
            },
            None => &item.path,
        };
        if item.kind == "tree" {
            continue;
        }
        if !item.is_regular_file()
            || !managed_member_path(path)
            || !rpc::bounded_text(path, 1024)
            || path.eq_ignore_ascii_case(SKILL_RECORD)
            || path.eq_ignore_ascii_case(super::mirror::MIRROR_RECORD)
            || path
                .split('/')
                .any(|segment| segment.len() > 255 || segment.eq_ignore_ascii_case(".git"))
        {
            return Err(invalid_bundle());
        }
        let size = item.size.ok_or_else(invalid_bundle)?;
        let max = if path == "SKILL.md" {
            rpc::MAX_SKILL_PREVIEW_BYTES
        } else {
            MAX_FILE_BYTES
        };
        if size > max || size > MAX_BUNDLE_BYTES - bytes || members.len() == MAX_FILES {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "catalog skill exceeds its bundle limits",
            ));
        }
        bytes += size;
        let id = item
            .sha
            .filter(|sha| registered::valid_oid(sha))
            .and_then(|sha| gix::hash::ObjectId::from_hex(sha.as_bytes()).ok())
            .ok_or_else(invalid_bundle)?;
        if members
            .insert(path.to_owned(), BundleMember { size, id })
            .is_some()
        {
            return Err(invalid_bundle());
        }
    }
    if !members.contains_key("SKILL.md") {
        return Err(error(
            RpcErrorCode::Gone,
            "catalog skill has no SKILL.md at the selected commit",
        ));
    }
    Ok(members)
}

fn raw_url(source: &rpc::SkillSourceSpec, commit: &str, path: &str) -> Option<Url> {
    let (owner, repo) = source.repo.split_once('/')?;
    let mut url = Url::parse("https://raw.githubusercontent.com/").ok()?;
    let mut segments = url.path_segments_mut().ok()?;
    segments.pop_if_empty().extend([owner, repo, commit]);
    if let Some(directory) = &source.path {
        segments.extend(directory.split('/'));
    }
    segments.extend(path.split('/'));
    drop(segments);
    Some(url)
}

fn directory_name(
    source: &rpc::SkillSourceSpec,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<String, RpcError> {
    let markdown = files
        .get("SKILL.md")
        .and_then(|entry| std::str::from_utf8(entry).ok())
        .ok_or_else(invalid_bundle)?;
    if let Some(name) = skill_name(markdown).filter(|name| rpc::valid_catalog_skill_directory(name))
    {
        return Ok(name.to_owned());
    }
    let location = source.path.as_deref().unwrap_or(&source.repo);
    let name = location.rsplit('/').next().unwrap_or_default();
    let slug = name
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if !rpc::valid_catalog_skill_directory(&slug) {
        return Err(invalid_bundle());
    }
    Ok(slug)
}

fn publish_catalog(
    writer: &ConfinedFileWriter,
    target: &rpc::CatalogSkillTarget,
    directory: &str,
    commit: &str,
    files: &BTreeMap<String, Vec<u8>>,
    legacy_id: Option<&str>,
    update: bool,
) -> Result<bool, RpcError> {
    let result = publish_bundle(
        writer,
        &target.id,
        target.provider,
        directory,
        Some(commit),
        files,
        Publication::updating(update),
    );
    match (result, legacy_id) {
        (Err(cause), Some(legacy_id)) if cause.code == RpcErrorCode::Conflict && !update => {
            legacy::adopt_catalog(writer, target, legacy_id, directory, commit, files)?;
            Ok(false)
        }
        (result, _) => result,
    }
}

/// One managed copy per skill and provider (legacy `writeSkillLocked`): the
/// copies `installed` replaced go, with their mirrors. Files the person
/// edited stay, unmanaged.
pub(super) fn retire_others(
    workspace: &Path,
    storage: &Path,
    writer: &ConfinedFileWriter,
    managed: Vec<rpc::CatalogInstallationTarget>,
    installed: &rpc::CatalogInstallationTarget,
) -> Result<(), RpcError> {
    for previous in managed.into_iter().filter(|target| target != installed) {
        match previous {
            rpc::CatalogInstallationTarget::External(target) => {
                remove(writer, &target)?;
                mirror::reconcile_catalog_removals(workspace, storage, writer, &[target]);
            }
            rpc::CatalogInstallationTarget::Bundled(target) => {
                BundledSkills::remove(writer, &target)?;
                mirror::reconcile(workspace, writer, [target]);
            }
        }
    }
    Ok(())
}

fn remove(
    writer: &ConfinedFileWriter,
    target: &rpc::InstalledCatalogSkill,
) -> Result<rpc::BundledSkillRemoval, RpcError> {
    let destination =
        Path::new(target.provider.definition().project_skills).join(&target.directory);
    let Some(previous) = read_ownership(
        writer,
        &destination,
        &target.id,
        target.provider,
        Some(&target.directory),
    )?
    else {
        return Ok(rpc::BundledSkillRemoval::AlreadyUnmanaged);
    };
    mirror::catalog::record_removal(writer, target)?;
    let retained = writer
        .remove_managed_directory(&destination, &previous, SKILL_RECORD)
        .map_err(installation_error)?;
    Ok(if retained {
        rpc::BundledSkillRemoval::RemovedKeepingLocalEntries
    } else {
        rpc::BundledSkillRemoval::Removed
    })
}

fn invalid_bundle() -> RpcError {
    error(
        RpcErrorCode::InvalidRequest,
        "GitHub skill bundle has invalid contents or member paths",
    )
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod phase2_skill_service;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::AgentProvider;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};

    const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SKILL_BLOB: &str = "81a7072265d251558e28859d650510f211349dbc";
    const BINARY_BLOB: &str = "85df50785d62d3b05ab03d9cbf7e4a0b49449730";

    #[tokio::test]
    async fn canceled_curated_download_releases_installation_without_publishing() {
        const CONTENT: &[u8] = b"---\nname: cate-cli\n---\nRetry bytes\n";
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = std::sync::Arc::new(config.acquire_local_endpoint().unwrap())
            .open_trust(crate::workspace::SettingsView::defaults())
            .await
            .unwrap();
        let trust = owner.handle();
        trust
            .change(cate_protocol::trust_rpc::TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let catalog = BundledSkills::open(None).await.unwrap();
        let target = rpc::CatalogSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, suspended) = tokio::sync::oneshot::channel::<()>();
        let mut install = Box::pin(catalog.install_catalog_with(
            &trust,
            target.clone(),
            false,
            |source, registration| async move {
                assert_eq!(source.reference.as_deref(), Some("main"));
                assert!(registration.is_none());
                started.send(()).unwrap();
                suspended.await.unwrap();
                panic!("the canceled fetch resumed");
            },
        ));
        tokio::select! {
            result = &mut install => panic!("the first install finished before cancellation: {result:?}"),
            ready = ready => ready.unwrap(),
        }

        let blocked = catalog
            .install_catalog_with(&trust, target.clone(), false, |_, _| async {
                panic!("an overlapping install fetched a bundle");
            })
            .await;
        assert_eq!(blocked.unwrap_err().code, RpcErrorCode::ResourceExhausted);

        drop(install);
        assert!(release.send(()).is_err());
        assert!(
            !root
                .join(target.provider.definition().project_skills)
                .exists()
        );

        let installed = catalog
            .install_catalog_with(&trust, target, false, |source, registration| async move {
                assert_eq!(source.reference.as_deref(), Some("main"));
                assert!(registration.is_none());
                Ok(FetchedBundle {
                    commit: COMMIT.into(),
                    files: BTreeMap::from([("SKILL.md".into(), CONTENT.to_vec())]),
                    proves_legacy_path: false,
                })
            })
            .await
            .unwrap();
        assert!(!installed.reused);
        assert_eq!(installed.commit, COMMIT);
        assert_eq!(fs::read(root.join(installed.entry)).unwrap(), CONTENT);
    }

    #[tokio::test]
    async fn curated_install_revalidates_the_selected_source_after_fetch() {
        const ID: &str = "cate/cate-cli";
        const CONTENT: &[u8] = b"---\nname: cate-cli\n---\nExact downloaded bytes\n";
        let remote_failure = error(
            RpcErrorCode::ResourceExhausted,
            "fixture bundle rate limited",
        );
        for (id, reference, expected, download_fails) in [
            (
                "test/replacement-skill",
                "main",
                Some(RpcErrorCode::Gone),
                false,
            ),
            (
                "test/replacement-skill",
                "main",
                Some(RpcErrorCode::Gone),
                true,
            ),
            (ID, "release", Some(RpcErrorCode::Conflict), false),
            (ID, "release", Some(RpcErrorCode::Conflict), true),
            (ID, "main", None, false),
            (ID, "main", None, true),
        ] {
            let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            fs::create_dir(&root).unwrap();
            let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let owner = std::sync::Arc::new(config.acquire_local_endpoint().unwrap())
                .open_trust(crate::workspace::SettingsView::defaults())
                .await
                .unwrap();
            let trust = owner.handle();
            trust
                .change(cate_protocol::trust_rpc::TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let catalog = BundledSkills::open(None).await.unwrap();
            let target = rpc::CatalogSkillTarget {
                id: ID.into(),
                provider: AgentProvider::Codex,
            };
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = tokio::sync::oneshot::channel();
            let failed_download = download_fails.then(|| remote_failure.clone());
            let install = catalog.install_catalog_with(
                &trust,
                target,
                false,
                |source, registration| async move {
                    assert_eq!(source.reference.as_deref(), Some("main"));
                    assert!(registration.is_none());
                    started.send(()).unwrap();
                    resume.await.unwrap();
                    if let Some(failure) = failed_download {
                        return Err(failure);
                    }
                    Ok(FetchedBundle {
                        commit: COMMIT.into(),
                        files: BTreeMap::from([("SKILL.md".into(), CONTENT.to_vec())]),
                        proves_legacy_path: false,
                    })
                },
            );
            let refresh = async {
                ready.await.unwrap();
                let index = serde_json::json!({
                "generatedAt": "2099-10-01T00:00:00.000Z",
                "skills": [{
                    "id": id,
                    "name": "Cate CLI",
                    "description": "Refreshed fixture metadata",
                    "provenance": "curated",
                    "source": {"repo": "0-ai-ug/cate", "ref": reference, "path": "skills/cate-cli"}
                }]
            }).to_string();
                let report = catalog.curated.refresh_bytes(index.as_bytes()).await;
                assert_eq!(report.status, rpc::CatalogRefreshStatus::Refreshed);
                release.send(()).unwrap();
            };
            let (result, ()) = tokio::join!(install, refresh);
            if let Some(code) = expected.or(download_fails.then_some(remote_failure.code)) {
                let failure = result.unwrap_err();
                assert_eq!(failure.code, code);
                if expected.is_none() {
                    assert_eq!(failure, remote_failure);
                }
                assert!(
                    !root
                        .join(AgentProvider::Codex.definition().project_skills)
                        .exists()
                );
            } else {
                let installed = result.unwrap();
                assert_eq!(installed.commit, COMMIT);
                assert_eq!(fs::read(root.join(installed.entry)).unwrap(), CONTENT);
            }
        }
    }

    fn tree(entries: serde_json::Value) -> registered::Tree {
        serde_json::from_value(serde_json::json!({
            "sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "truncated": false,
            "tree": entries,
        }))
        .unwrap()
    }

    #[test]
    fn bundle_members_require_complete_bounded_regular_files_in_the_selected_folder() {
        let expected = bundle_members(
            tree(serde_json::json!([
                {"path": "skill/SKILL.md", "type": "blob", "mode": "100644", "size": 9, "sha": SKILL_BLOB},
                {"path": "skill/ref/second %#", "type": "blob", "mode": "100755", "size": 4, "sha": BINARY_BLOB},
                {"path": "skill-other/link", "type": "blob", "mode": "120000", "size": 8},
            ])),
            Some("skill"),
        )
        .unwrap();
        assert_eq!(expected.len(), 2);
        assert_eq!(expected["SKILL.md"].size, 9);
        assert_eq!(expected["ref/second %#"].size, 4);
        let source = rpc::SkillSourceSpec {
            repo: "example/skills".into(),
            reference: None,
            path: Some("skill".into()),
        };
        assert_eq!(
            raw_url(&source, "commit", "ref/second %#")
                .unwrap()
                .as_str(),
            "https://raw.githubusercontent.com/example/skills/commit/skill/ref/second%20%25%23"
        );
        for item in [
            serde_json::json!({"path": "skill/link", "type": "blob", "mode": "120000", "size": 8}),
            serde_json::json!({"path": "skill/../escape", "type": "blob", "mode": "100644", "size": 8}),
            serde_json::json!({"path": "skill/.CATE-SKILL.JSON", "type": "blob", "mode": "100644", "size": 8}),
            serde_json::json!({"path": "skill/SKILL.md", "type": "blob", "mode": "100644", "size": 9}),
            serde_json::json!({"path": "skill/SKILL.md", "type": "blob", "mode": "100644", "size": 9, "sha": "not-an-oid"}),
        ] {
            assert_eq!(
                bundle_members(tree(serde_json::json!([item])), Some("skill"))
                    .unwrap_err()
                    .code,
                RpcErrorCode::InvalidRequest
            );
        }
        let oversized = tree(serde_json::json!([
            {"path": "skill/SKILL.md", "type": "blob", "mode": "100644", "size": rpc::MAX_SKILL_PREVIEW_BYTES + 1},
        ]));
        assert_eq!(
            bundle_members(oversized, Some("skill")).unwrap_err().code,
            RpcErrorCode::ResourceExhausted
        );
    }

    #[tokio::test]
    async fn catalog_download_requires_every_member_to_match_its_git_blob() {
        let source = rpc::SkillSourceSpec {
            repo: "example/skills".into(),
            reference: Some(COMMIT.into()),
            path: Some("skill".into()),
        };
        let verify = |binary: &'static [u8]| {
            fetch_bundle_files(
                &source,
                COMMIT,
                tree(serde_json::json!([
                    {"path": "skill/SKILL.md", "type": "blob", "mode": "100644", "size": 9, "sha": SKILL_BLOB},
                    {"path": "skill/ref/data", "type": "blob", "mode": "100644", "size": 4, "sha": BINARY_BLOB},
                ])),
                move |url, size| {
                    assert_eq!(url.host_str(), Some("raw.githubusercontent.com"));
                    let body = match url.path() {
                        path if path == format!("/example/skills/{COMMIT}/skill/SKILL.md") => {
                            assert_eq!(size, 9);
                            b"SKILL.md\n".as_slice()
                        }
                        path if path == format!("/example/skills/{COMMIT}/skill/ref/data") => {
                            assert_eq!(size, 4);
                            binary
                        }
                        other => panic!("unexpected catalog download: {other}"),
                    };
                    std::future::ready(Ok(body.to_vec()))
                },
            )
        };
        for body in [b"bad!".as_slice(), b"abc"] {
            assert_eq!(
                verify(body).await.unwrap_err().code,
                RpcErrorCode::InvalidRequest
            );
        }
        let verified = verify(b"abcd").await.unwrap();
        assert_eq!(verified["SKILL.md"], b"SKILL.md\n");
        assert_eq!(verified["ref/data"], b"abcd");
    }

    #[test]
    fn remote_ownership_is_separate_and_local_edits_survive_offline_removal() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let writer = ConfinedFileWriter::open(&fixture.root().canonicalize().unwrap()).unwrap();
        let target = rpc::InstalledCatalogSkill {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
            directory: "remote-skill".into(),
        };
        let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut files = BTreeMap::from([
            (
                "SKILL.md".into(),
                b"---\nname: remote-skill\n---\n# Skill".to_vec(),
            ),
            ("refs/data.bin".into(), vec![0, 0xff]),
        ]);
        let publish = |files: &_, name: &str, remote_commit: Option<&str>, update| {
            publish_bundle(
                &writer,
                &target.id,
                target.provider,
                name,
                remote_commit,
                files,
                Publication::updating(update),
            )
        };
        assert!(publish(&files, "bundled-skill", None, false).unwrap());
        assert_eq!(
            remove(
                &writer,
                &rpc::InstalledCatalogSkill {
                    directory: "bundled-skill".into(),
                    ..target.clone()
                }
            )
            .unwrap_err()
            .code,
            RpcErrorCode::Conflict
        );
        assert!(publish(&files, &target.directory, Some(commit), false).unwrap());
        assert!(!publish(&files, &target.directory, Some(commit), false).unwrap());

        let directory = fixture.root().join(".codex/skills").join(&target.directory);
        let refs = directory.join("refs/data.bin");
        assert_eq!(fs::read(&refs).unwrap(), [0, 0xff]);
        fs::write(&refs, b"edited").unwrap();
        files.insert("refs/data.bin".into(), vec![1, 2, 3]);
        assert_eq!(
            publish(&files, &target.directory, Some(commit), true)
                .unwrap_err()
                .code,
            RpcErrorCode::Conflict
        );
        assert_eq!(fs::read(&refs).unwrap(), b"edited");
        fs::write(&refs, [0, 0xff]).unwrap();
        assert!(publish(&files, &target.directory, Some(commit), true).unwrap());
        assert_eq!(fs::read(&refs).unwrap(), [1, 2, 3]);
        fs::write(&refs, b"user copy").unwrap();
        assert_eq!(
            remove(&writer, &target).unwrap(),
            rpc::BundledSkillRemoval::RemovedKeepingLocalEntries
        );
        assert_eq!(fs::read(refs).unwrap(), b"user copy");
        assert!(!directory.join(SKILL_RECORD).exists());
        assert!(!directory.join("SKILL.md").exists());
    }

    #[test]
    fn curated_install_adopts_only_verified_legacy_ownership() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let writer = ConfinedFileWriter::open(&root.canonicalize().unwrap()).unwrap();
        let target = rpc::CatalogSkillTarget {
            id: "academic-research-skills/academic-paper".into(),
            provider: AgentProvider::Codex,
        };
        let name = "academic-paper";
        let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let destination = root.join(".codex/skills").join(name);
        let marker = destination.join(SKILL_RECORD);
        let files = BTreeMap::<String, _>::from([
            (
                "SKILL.md".into(),
                b"---\nname: academic-paper\n---\n# Skill".to_vec(),
            ),
            ("refs/data.bin".into(), vec![0, 0xff]),
        ]);
        let digests: BTreeMap<_, _> = files
            .iter()
            .map(|(path, bytes)| (path.clone(), cate_foundation::sha256_hex(bytes)))
            .collect();
        let manifest = root.join(".cate/skills.json");
        let row = serde_json::json!({
            "skillId": target.id,
            "targetId": "codex",
            "name": "Academic Paper",
            "origin": "local",
            "path": "/earlier/checkout/.codex/skills/academic-paper/SKILL.md",
            "managedFiles": digests,
        });
        let write_legacy = |rows: &[serde_json::Value]| {
            fs::write(
                &manifest,
                serde_json::to_vec(&serde_json::json!({"skills": rows})).unwrap(),
            )
            .unwrap();
        };
        let install = |legacy_id, update| {
            publish_catalog(&writer, &target, name, commit, &files, legacy_id, update)
        };
        let curated = Some(target.id.as_str());
        let refuse = || {
            assert_eq!(
                install(curated, false).unwrap_err().code,
                RpcErrorCode::Conflict
            );
            assert!(!marker.exists());
        };

        fs::create_dir_all(destination.join("refs")).unwrap();
        fs::create_dir(root.join(".cate")).unwrap();
        let markdown = destination.join("SKILL.md");
        let binary = destination.join("refs/data.bin");
        fs::write(&markdown, &files["SKILL.md"]).unwrap();
        fs::write(&binary, &files["refs/data.bin"]).unwrap();
        refuse();
        let mut other = row.clone();
        other["skillId"] = "another/skill".into();
        write_legacy(std::slice::from_ref(&other));
        refuse();
        write_legacy(&[row.clone(), other]);
        refuse();
        let mut other_origin = row.clone();
        other_origin["origin"] = "workspace".into();
        write_legacy(&[other_origin]);
        refuse();
        let mut wrong_hash = row.clone();
        wrong_hash["managedFiles"]["SKILL.md"] = "wrong".into();
        write_legacy(&[wrong_hash]);
        refuse();

        write_legacy(std::slice::from_ref(&row));
        let legacy = fs::read(&manifest).unwrap();
        let duplicate_hash = String::from_utf8(legacy.clone())
            .unwrap()
            .replace("\"SKILL.md\":", "\"SKILL.md\":\"duplicate\",\"SKILL.md\":");
        fs::write(&manifest, duplicate_hash).unwrap();
        refuse();
        fs::write(&manifest, &legacy).unwrap();
        assert_eq!(
            install(None, false).unwrap_err().code,
            RpcErrorCode::Conflict
        );
        assert_eq!(
            install(curated, true).unwrap_err().code,
            RpcErrorCode::Conflict
        );
        fs::write(&binary, b"edited").unwrap();
        refuse();
        assert_eq!(fs::read(&binary).unwrap(), b"edited");
        fs::remove_file(&binary).unwrap();
        let alias = root.join("matching-binary");
        fs::write(&alias, &files["refs/data.bin"]).unwrap();
        symlink(&alias, &binary).unwrap();
        refuse();
        fs::remove_file(&binary).unwrap();
        fs::write(&binary, &files["refs/data.bin"]).unwrap();
        let inode = fs::metadata(&binary).unwrap().ino();
        let extra = destination.join("notes.txt");
        fs::write(&extra, b"local").unwrap();

        assert!(!install(curated, false).unwrap());
        let recorded = fs::read(&marker).unwrap();
        let native: serde_json::Value = serde_json::from_slice(&recorded).unwrap();
        assert_eq!(native["id"], target.id);
        assert_eq!(native["provider"], "codex");
        assert_eq!(native["catalog"]["commit"], commit);
        assert_eq!(native["catalog"]["directory"], name);
        assert_eq!(native["files"], row["managedFiles"]);
        assert_eq!(fs::metadata(&binary).unwrap().ino(), inode);
        assert_eq!(fs::read(&manifest).unwrap(), legacy);
        assert!(!install(curated, false).unwrap());
        assert_eq!(fs::read(&marker).unwrap(), recorded);

        let installed = rpc::InstalledCatalogSkill {
            id: target.id,
            provider: target.provider,
            directory: name.into(),
        };
        assert_eq!(
            remove(&writer, &installed).unwrap(),
            rpc::BundledSkillRemoval::RemovedKeepingLocalEntries
        );
        assert!(!marker.exists());
        assert!(!markdown.exists());
        assert!(!binary.exists());
        assert_eq!(fs::read(&alias).unwrap(), [0, 0xff]);
        assert_eq!(fs::read(&extra).unwrap(), b"local");
    }

    #[test]
    fn registered_install_records_native_identity_only_for_verified_legacy_copy() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let writer = ConfinedFileWriter::open(&root.canonicalize().unwrap()).unwrap();
        let registration = rpc::SkillSource {
            id: "b0c971d3-566d-4fa0-8f32-f7053de9a7ec".into(),
            repo: "example/fixture".into(),
            reference: Some(COMMIT.into()),
            path: Some("skills".into()),
        };
        let source = rpc::SkillSourceSpec {
            path: Some("skills/upstream".into()),
            ..registration.spec()
        };
        let native_id = format!(
            "registered-{}/{}",
            registration.id,
            cate_foundation::sha256_hex(b"skills/upstream"),
        );
        let target = rpc::CatalogSkillTarget {
            id: native_id.clone(),
            provider: AgentProvider::Codex,
        };
        let directory = "fixture";
        let legacy_id = format!("{}/{directory}", registration.id);
        let markdown = b"---\nname: fixture\n---\n# Skill";
        let files = BTreeMap::from([("SKILL.md".into(), markdown.to_vec())]);
        let destination = root.join(".codex/skills").join(directory);
        let marker = destination.join(SKILL_RECORD);
        fs::create_dir_all(&destination).unwrap();
        fs::create_dir(root.join(".cate")).unwrap();
        let manifest = root.join(".cate/skills.json");
        let row = serde_json::json!({
            "skillId": legacy_id,
            "targetId": "codex",
            "name": "fixture",
            "origin": "local",
            "managedFiles": {"SKILL.md": cate_foundation::sha256_hex(markdown)},
        });
        let write_legacy = |rows: &[serde_json::Value]| {
            fs::write(&manifest, serde_json::json!({"skills": rows}).to_string()).unwrap();
        };
        let install = |tree, update| {
            let id = registered::proves_legacy_path(&registration, &source, COMMIT, &tree)
                .then_some(legacy_id.as_str());
            publish_catalog(&writer, &target, directory, COMMIT, &files, id, update)
        };
        let single = || {
            tree(serde_json::json!([
                {"path": "skills/upstream/SKILL.md", "type": "blob", "mode": "100644"},
            ]))
        };
        let refuse = |result: Result<bool, RpcError>| {
            assert_eq!(result.unwrap_err().code, RpcErrorCode::Conflict);
            assert!(!marker.exists());
        };
        let skill = destination.join("SKILL.md");
        fs::write(&skill, markdown).unwrap();
        write_legacy(std::slice::from_ref(&row));
        refuse(install(
            tree(serde_json::json!([
                {"path": "skills/upstream/SKILL.md", "type": "blob", "mode": "100644"},
                {"path": "skills/alternate/SKILL.md", "type": "blob", "mode": "100644"},
            ])),
            false,
        ));
        refuse(install(single(), true));
        let mut other = row.clone();
        other["skillId"] = "11111111-1111-1111-1111-111111111111/fixture".into();
        write_legacy(std::slice::from_ref(&other));
        refuse(install(single(), false));
        write_legacy(&[row.clone(), other]);
        refuse(install(single(), false));
        write_legacy(&[row]);
        fs::write(&skill, b"edited").unwrap();
        refuse(install(single(), false));
        assert_eq!(fs::read(&skill).unwrap(), b"edited");
        fs::write(&skill, markdown).unwrap();
        let inode = fs::metadata(&skill).unwrap().ino();
        let legacy = fs::read(&manifest).unwrap();
        assert!(!install(single(), false).unwrap());
        assert!(!install(single(), false).unwrap());
        assert_eq!(fs::metadata(&skill).unwrap().ino(), inode);
        assert_eq!(fs::read(&manifest).unwrap(), legacy);
        let record: serde_json::Value = serde_json::from_slice(&fs::read(marker).unwrap()).unwrap();
        assert_eq!(record["id"], native_id);
        assert_eq!(record["catalog"]["commit"], COMMIT);
        assert_eq!(
            remove(
                &writer,
                &rpc::InstalledCatalogSkill {
                    id: native_id,
                    provider: AgentProvider::Codex,
                    directory: directory.into(),
                }
            )
            .unwrap(),
            rpc::BundledSkillRemoval::Removed,
        );
        assert!(!destination.exists());
    }

    #[test]
    fn catalog_mutations_reconcile_only_owned_ready_worktree_mirrors() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        fs::create_dir(&workspace).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("/usr/bin/git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .current_dir(&workspace)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-b", "main"]);
        git(&["commit", "--allow-empty", "--no-gpg-sign", "-m", "fixture"]);
        let linked = ["clean", "edited", "independent"].map(|name| {
            let checkout = root.join(name);
            git(&["worktree", "add", "-b", name, checkout.to_str().unwrap()]);
            checkout
        });
        let [clean, edited, independent] =
            linked.map(|checkout| checkout.join(".codex/skills/fixture"));
        let lookalike = root.join("lookalike");
        fs::create_dir(&lookalike).unwrap();
        fs::write(
            lookalike.join(".git"),
            b"gitdir: ../workspace/.git/worktrees/clean\n",
        )
        .unwrap();
        let writer = ConfinedFileWriter::open(&workspace).unwrap();
        let target = rpc::CatalogSkillTarget {
            id: "example/fixture".into(),
            provider: AgentProvider::Codex,
        };
        fs::create_dir_all(&independent).unwrap();
        fs::write(independent.join("SKILL.md"), b"independent").unwrap();
        let target = rpc::InstalledCatalogSkill {
            id: target.id,
            provider: target.provider,
            directory: "fixture".into(),
        };
        let mut files = BTreeMap::from([
            (
                "SKILL.md".into(),
                b"---\nname: fixture\n---\nFirst".to_vec(),
            ),
            ("data.bin".into(), vec![0, 255]),
        ]);
        let install = |commit, files: &_, update| {
            assert!(
                publish_bundle(
                    &writer,
                    &target.id,
                    target.provider,
                    &target.directory,
                    Some(commit),
                    files,
                    Publication::updating(update)
                )
                .unwrap()
            );
            mirror::reconcile_catalog(&workspace, &writer, &target);
        };
        install(COMMIT, &files, false);
        for checkout in [&clean, &edited] {
            assert_eq!(
                fs::read(checkout.join("SKILL.md")).unwrap(),
                files["SKILL.md"]
            );
            assert!(!checkout.join(SKILL_RECORD).exists());
            let marker: serde_json::Value =
                serde_json::from_slice(&fs::read(checkout.join(mirror::MIRROR_RECORD)).unwrap())
                    .unwrap();
            assert_eq!(marker["skill"]["id"], target.id);
            assert_eq!(marker["skill"]["catalog"]["commit"], COMMIT);
        }
        assert!(!lookalike.join(".codex").exists());

        fs::write(edited.join("data.bin"), b"checkout edit").unwrap();
        let original = files
            .insert(
                "SKILL.md".into(),
                b"---\nname: fixture\n---\nSecond".to_vec(),
            )
            .unwrap();
        let next_commit = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        install(next_commit, &files, true);
        assert_eq!(fs::read(clean.join("SKILL.md")).unwrap(), files["SKILL.md"]);
        assert_eq!(fs::read(edited.join("SKILL.md")).unwrap(), original);
        assert_eq!(
            remove(&writer, &target).unwrap(),
            rpc::BundledSkillRemoval::Removed
        );
        mirror::reconcile_catalog_removals(
            &workspace,
            &root.join("data"),
            &writer,
            std::slice::from_ref(&target),
        );
        assert!(!clean.exists());
        assert!(!edited.join("SKILL.md").exists());
        assert!(!edited.join(mirror::MIRROR_RECORD).exists());
        assert_eq!(fs::read(edited.join("data.bin")).unwrap(), b"checkout edit");
        assert_eq!(
            fs::read(independent.join("SKILL.md")).unwrap(),
            b"independent"
        );
    }
}
