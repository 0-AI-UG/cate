use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, skill_rpc as rpc};
use cate_transport::RpcRequest;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    ops::Bound,
    path::{Path, PathBuf},
    sync::Arc,
};

const SKILL_RECORD_FORMAT: u32 = 1;
const SKILL_RECORD: &str = ".cate-skill.json";
const MAX_SKILL_RECORD_BYTES: usize = 1024 * 1024;
mod curated;
mod external;
pub(crate) mod http;
mod legacy;
mod mirror;
mod preview;
mod registered;
mod seed;
pub(crate) mod sources;

use seed::{SeedIntent, set_intent};

pub(crate) fn reconcile_linked_catalog_skills(
    workspace: &Path,
    storage: &Path,
    identity: (u64, u64),
    worktree: &cate_protocol::repository_rpc::LinkedWorktree,
) {
    if matches!(
        worktree.checkout,
        cate_protocol::repository_rpc::LinkedCheckout::Ready { .. }
    ) && let Ok(writer) = cate_foundation::ConfinedFileWriter::open_matching(workspace, identity)
    {
        mirror::reconcile_catalogs(workspace, storage, &writer, Some(&worktree.registration));
    }
}

pub(crate) struct BundledSkills {
    curated: curated::CuratedCatalog,
    previews: preview::PreviewReads,
    registered: registered::RegisteredCatalog,
    external_install: tokio::sync::Mutex<()>,
    catalog_mirrors_changed: Arc<tokio::sync::Notify>,
    skills: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
}

impl BundledSkills {
    pub async fn open(root: Option<PathBuf>) -> io::Result<Self> {
        tokio::task::spawn_blocking(move || {
            let curated = curated::CuratedCatalog::load()?;
            let members = root
                .as_deref()
                .map(cate_foundation::installed_engine_skills)
                .transpose()
                .map_err(io::Error::other)?
                .unwrap_or_default();
            let mut catalog = Self {
                curated,
                previews: preview::PreviewReads::new(),
                registered: registered::RegisteredCatalog::default(),
                external_install: tokio::sync::Mutex::new(()),
                catalog_mirrors_changed: Arc::default(),
                skills: BTreeMap::new(),
            };
            for (member, bytes) in members {
                if let Some((id, path)) = member
                    .strip_prefix("skills/")
                    .and_then(|path| path.split_once('/'))
                {
                    catalog
                        .skills
                        .entry(format!("{}{id}", rpc::BUNDLED_SKILL_ID_PREFIX))
                        .or_default()
                        .insert(path.to_owned(), bytes);
                }
            }
            Ok(catalog)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn call(self: &Arc<Self>, trust: &crate::TrustHandle, request: RpcRequest) -> Reply {
        let update = request.method == rpc::UPDATE_BUNDLED;
        let update_catalog = request.method == rpc::UPDATE_CATALOG;
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(cause) => return Reply::Error(cause),
        };
        let reply = match call {
            rpc::Call::Bundled(request) if request.valid() => {
                let after = request.after.map_or(Bound::Unbounded, Bound::Excluded);
                let mut page = self
                    .skills
                    .range((after, Bound::Unbounded))
                    .take(rpc::MAX_BUNDLED_SKILLS_PER_PAGE + 1)
                    .map(|(id, files)| rpc::BundledSkill {
                        id: id.clone(),
                        file_count: files.len() as u32,
                    })
                    .collect::<Vec<_>>();
                let next = if page.len() > rpc::MAX_BUNDLED_SKILLS_PER_PAGE {
                    page.truncate(rpc::MAX_BUNDLED_SKILLS_PER_PAGE);
                    page.last().map(|skill| skill.id.clone())
                } else {
                    None
                };
                rpc::Bundled::reply(&rpc::BundledSkillPage { skills: page, next })
            }
            rpc::Call::ReadBundled(request) if request.valid() => {
                let Some(file) = self
                    .skills
                    .get(&request.id)
                    .and_then(|files| files.get(&request.path))
                else {
                    return error(RpcErrorCode::Gone, "bundled skill file is unavailable");
                };
                let offset = request.offset as usize;
                if offset > file.len() {
                    return error(RpcErrorCode::InvalidRequest, "invalid skill file offset");
                }
                let end = (offset + rpc::MAX_BUNDLED_SKILL_CHUNK).min(file.len());
                rpc::ReadBundled::reply(&rpc::BundledSkillChunk {
                    bytes: file[offset..end].to_vec(),
                    total_bytes: file.len() as u32,
                    next_offset: (end < file.len()).then_some(end as u32),
                })
            }
            rpc::Call::InstallBundled(request) | rpc::Call::UpdateBundled(request)
                if request.valid() =>
            {
                let catalog = self.clone();
                let storage = trust.skill_state_directory().to_owned();
                match trust
                    .write_project_skill(false, move |root, writer| {
                        let installed = rpc::CatalogInstallationTarget::Bundled(request.clone());
                        let managed =
                            mirror::catalog::managed(&writer, &request.id, request.provider)?;
                        let moves = !managed.is_empty() && !managed.contains(&installed);
                        let publication = Publication::updating(update && !moves);
                        let result = catalog.install(&writer, request.clone(), publication)?;
                        external::retire_others(root, &storage, &writer, managed, &installed)?;
                        mirror::reconcile(root, &writer, [request]);
                        Ok(result)
                    })
                    .await
                {
                    Ok(result) if update => rpc::UpdateBundled::reply(&result),
                    Ok(result) => rpc::InstallBundled::reply(&result),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::ReinstallBundled(request) if request.valid() => {
                if !self.skills.contains_key(&request.id) {
                    return error(RpcErrorCode::Gone, "bundled skill is unavailable");
                }
                let catalog = self.clone();
                let storage = trust.skill_state_directory().to_owned();
                match trust
                    .write_project_skill(false, move |root, writer| {
                        catalog.reinstall(root, &storage, &writer, &request.id)
                    })
                    .await
                {
                    Ok(installed_targets) => {
                        rpc::ReinstallBundled::reply(&rpc::ReinstalledBundledSkill {
                            installed_targets,
                        })
                    }
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::AdoptLegacyBundled(request) if request.valid() => {
                let catalog = self.clone();
                match trust
                    .write_project_skill(false, move |root, writer| {
                        let result = catalog.adopt_legacy(&writer, request.clone())?;
                        mirror::reconcile(root, &writer, [request]);
                        Ok(result)
                    })
                    .await
                {
                    Ok(result) => rpc::AdoptLegacyBundled::reply(&result),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::RemoveBundled(request) if request.valid() => {
                match trust
                    .write_project_skill(false, move |root, writer| {
                        let result = Self::remove(&writer, &request)?;
                        mirror::reconcile(root, &writer, [request]);
                        Ok(result)
                    })
                    .await
                {
                    Ok(result) => rpc::RemoveBundled::reply(&result),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::SyncWorktree(request) if request.valid() => {
                match trust
                    .write_project_skill(false, move |root, writer| {
                        mirror::sync(root, &writer, &request)
                    })
                    .await
                {
                    Ok(result) => rpc::SyncWorktree::reply(&result),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            call @ (rpc::Call::Sources(()) | rpc::Call::AddSource(_)) => {
                return trust.skill_sources(call, |_| {}).await;
            }
            rpc::Call::RemoveSource(request) => return self.remove_source(trust, request).await,
            rpc::Call::RefreshSource(request) if rpc::valid_source_id(&request.id) => {
                match self.refresh_source(trust, request).await {
                    Ok(count) => rpc::RefreshSource::reply(&count),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::Catalog(request) if request.valid() => {
                match self.catalog_page(request).await {
                    Ok(page) => rpc::Catalog::reply(&page),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::RefreshCatalog(()) => {
                rpc::RefreshCatalog::reply(&self.curated.refresh().await)
            }
            rpc::Call::Preview(request) if request.valid() => match self.preview(request).await {
                Ok(preview) => rpc::Preview::reply(&preview),
                Err(cause) => return Reply::Error(cause),
            },
            rpc::Call::CatalogInstallations(request) if request.valid() => {
                match trust
                    .write_project_skill(false, move |_, writer| {
                        let targets = mirror::catalog::inventory(&writer, &request.id)?;
                        Ok(rpc::CatalogInstallationsSnapshot {
                            id: request.id,
                            targets,
                        })
                    })
                    .await
                {
                    Ok(snapshot) => rpc::CatalogInstallations::reply(&snapshot),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::InstallCatalog(request) | rpc::Call::UpdateCatalog(request)
                if request.valid() =>
            {
                match self.install_catalog(trust, request, update_catalog).await {
                    Ok(result) if update_catalog => rpc::UpdateCatalog::reply(&result),
                    Ok(result) => rpc::InstallCatalog::reply(&result),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            rpc::Call::RemoveCatalog(request) if request.valid() => {
                match self.remove_catalog(trust, request).await {
                    Ok(result) => rpc::RemoveCatalog::reply(&result),
                    Err(cause) => return Reply::Error(cause),
                }
            }
            _ => {
                return error(
                    RpcErrorCode::InvalidRequest,
                    "invalid bundled skill request",
                );
            }
        };
        reply.unwrap_or_else(|_| {
            error(
                RpcErrorCode::Internal,
                "could not encode bundled skill reply",
            )
        })
    }

    fn install(
        &self,
        writer: &cate_foundation::ConfinedFileWriter,
        request: rpc::BundledSkillTarget,
        publication: Publication,
    ) -> Result<rpc::BundledSkillInstallation, RpcError> {
        let err = |code, message: &str| RpcError {
            code,
            message: message.into(),
        };
        let files = self
            .skills
            .get(&request.id)
            .ok_or_else(|| err(RpcErrorCode::Gone, "bundled skill is unavailable"))?;
        let name = request
            .id
            .strip_prefix(rpc::BUNDLED_SKILL_ID_PREFIX)
            .expect("validated skill ID");
        let published = publish_bundle(
            writer,
            &request.id,
            request.provider,
            name,
            None,
            files,
            publication,
        )?;
        set_intent(writer, &request, SeedIntent::Wanted)?;
        let entry = format!(
            "{}/{name}/SKILL.md",
            request.provider.definition().project_skills
        );
        Ok(rpc::BundledSkillInstallation {
            id: request.id,
            provider: request.provider,
            entry,
            reused: !published,
        })
    }
    /// Legacy `seeder.reinstall`: the bundled copy for every agent that has the
    /// skill or whose project folder exists, also over edits and after a removal.
    fn reinstall(
        &self,
        root: &Path,
        storage: &Path,
        writer: &cate_foundation::ConfinedFileWriter,
        id: &str,
    ) -> Result<u32, RpcError> {
        let mut installed = 0;
        for provider in cate_model::AgentProvider::ALL {
            let target = rpc::BundledSkillTarget {
                id: id.to_owned(),
                provider,
            };
            let managed = mirror::catalog::managed(writer, id, provider)?;
            if managed.is_empty() && !seed::has_tool_directory(writer, provider)? {
                continue;
            }
            self.install(writer, target.clone(), Publication::Overwrite)?;
            let current = rpc::CatalogInstallationTarget::Bundled(target.clone());
            external::retire_others(root, storage, writer, managed, &current)?;
            mirror::reconcile(root, writer, [target]);
            installed += 1;
        }
        Ok(installed)
    }

    fn remove(
        writer: &cate_foundation::ConfinedFileWriter,
        request: &rpc::BundledSkillTarget,
    ) -> Result<rpc::BundledSkillRemoval, RpcError> {
        let name = request
            .id
            .strip_prefix(rpc::BUNDLED_SKILL_ID_PREFIX)
            .expect("validated skill ID");
        let destination = Path::new(request.provider.definition().project_skills).join(name);
        let Some(previous) = installed_ownership(writer, &destination, request)? else {
            return Ok(rpc::BundledSkillRemoval::AlreadyUnmanaged);
        };
        set_intent(writer, request, SeedIntent::Removed)?;
        let retained = writer
            .remove_managed_directory(&destination, &previous, SKILL_RECORD)
            .map_err(installation_error)?;
        Ok(if retained {
            rpc::BundledSkillRemoval::RemovedKeepingLocalEntries
        } else {
            rpc::BundledSkillRemoval::Removed
        })
    }
}

fn publish_bundle(
    writer: &cate_foundation::ConfinedFileWriter,
    id: &str,
    provider: cate_model::AgentProvider,
    name: &str,
    remote_commit: Option<&str>,
    files: &BTreeMap<String, Vec<u8>>,
    publication: Publication,
) -> Result<bool, RpcError> {
    let definition = provider.definition();
    if definition.skill_name_matches_directory
        && !files
            .get("SKILL.md")
            .is_some_and(|entry| matching_skill_name(entry, name))
    {
        return Err(RpcError {
            code: RpcErrorCode::InvalidRequest,
            message: "this provider requires the skill name to match its directory".into(),
        });
    }
    let manifest = SkillManifest {
        format: SKILL_RECORD_FORMAT,
        id: id.to_owned(),
        provider,
        catalog: remote_commit.map(|commit| CatalogBundleRecord {
            commit: commit.to_owned(),
            directory: name.to_owned(),
        }),
        files: files
            .iter()
            .map(|(name, data)| (name.clone(), cate_foundation::sha256_hex(data)))
            .collect(),
    };
    let record = serde_json::to_vec(&manifest).map_err(|_| RpcError {
        code: RpcErrorCode::Internal,
        message: "could not encode skill installation manifest".into(),
    })?;
    let mut bundle: BTreeMap<_, _> = files
        .iter()
        .map(|(name, data)| (name.clone(), data.as_slice()))
        .collect();
    bundle.insert(SKILL_RECORD.into(), &record);
    let destination = Path::new(definition.project_skills).join(name);
    let ownership = || {
        read_ownership(
            writer,
            &destination,
            id,
            provider,
            remote_commit.map(|_| name),
        )
    };
    match publication {
        Publication::New => writer.publish_new_directory(&destination, &bundle),
        Publication::Update => {
            let previous = ownership()?.ok_or_else(ownership_conflict)?;
            writer.update_directory(&destination, &previous, &bundle)
        }
        Publication::Overwrite
            if writer
                .has_unaliased_directory(&destination)
                .map_err(installation_error)? =>
        {
            let previous = ownership()?.unwrap_or_default();
            writer
                .overwrite_directory(&destination, &previous, &bundle)
                .map(|()| true)
        }
        Publication::Overwrite => writer.publish_new_directory(&destination, &bundle),
    }
    .map_err(installation_error)
}

/// What a bundle may do to the folder it goes to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Publication {
    /// Nothing is there yet.
    New,
    /// Replaces an unedited managed copy.
    Update,
    /// Replaces whatever is at the bundle's own paths.
    Overwrite,
}

impl Publication {
    fn updating(update: bool) -> Self {
        if update { Self::Update } else { Self::New }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SkillManifest {
    format: u32,
    id: String,
    provider: cate_model::AgentProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog: Option<CatalogBundleRecord>,
    #[serde(deserialize_with = "unique_hashes")]
    files: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CatalogBundleRecord {
    commit: String,
    directory: String,
}

impl SkillManifest {
    fn matches(
        &self,
        id: &str,
        provider: cate_model::AgentProvider,
        catalog_directory: Option<&str>,
    ) -> bool {
        self.format == SKILL_RECORD_FORMAT
            && self.id == id
            && self.provider == provider
            && match (&self.catalog, catalog_directory) {
                (Some(record), Some(directory)) => {
                    record.directory == directory && registered::valid_oid(&record.commit)
                }
                (None, None) => true,
                _ => false,
            }
            && self.files.contains_key("SKILL.md")
            && self.files.iter().all(|(path, digest)| {
                managed_member_path(path)
                    && digest.len() == 64
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
    }
}

fn unique_hashes<'de, D>(source: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::{Error, MapAccess, Visitor};

    struct Hashes;
    impl<'de> Visitor<'de> for Hashes {
        type Value = BTreeMap<String, String>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map of unique skill paths to hashes")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut input: M) -> Result<Self::Value, M::Error> {
            let mut hashes = BTreeMap::new();
            while let Some((path, hash)) = input.next_entry()? {
                if hashes.insert(path, hash).is_some() {
                    return Err(M::Error::custom("duplicate managed skill path"));
                }
            }
            Ok(hashes)
        }
    }

    source.deserialize_map(Hashes)
}

fn ownership_conflict() -> RpcError {
    RpcError {
        code: RpcErrorCode::Conflict,
        message: "skill ownership record is missing or invalid".into(),
    }
}

fn installed_ownership(
    writer: &cate_foundation::ConfinedFileWriter,
    destination: &Path,
    target: &rpc::BundledSkillTarget,
) -> Result<Option<BTreeMap<String, String>>, RpcError> {
    read_ownership(writer, destination, &target.id, target.provider, None)
}

fn read_ownership(
    writer: &cate_foundation::ConfinedFileWriter,
    destination: &Path,
    id: &str,
    provider: cate_model::AgentProvider,
    catalog_directory: Option<&str>,
) -> Result<Option<BTreeMap<String, String>>, RpcError> {
    let Some((mut record, hash)) = load_ownership(writer, destination)? else {
        return Ok(None);
    };
    if !record.matches(id, provider, catalog_directory) {
        return Err(ownership_conflict());
    }
    record.files.insert(SKILL_RECORD.into(), hash);
    Ok(Some(record.files))
}

fn load_ownership(
    writer: &cate_foundation::ConfinedFileWriter,
    destination: &Path,
) -> Result<Option<(SkillManifest, String)>, RpcError> {
    let bytes = match writer.read_unaliased(&destination.join(SKILL_RECORD), MAX_SKILL_RECORD_BYTES)
    {
        Ok(bytes) => bytes,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ownership_conflict()),
    };
    let record = serde_json::from_slice(&bytes).map_err(|_| ownership_conflict())?;
    Ok(Some((record, cate_foundation::sha256_hex(&bytes))))
}

fn managed_member_path(path: &str) -> bool {
    path != SKILL_RECORD
        && path != mirror::MIRROR_RECORD
        && !path.contains('\\')
        && !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

fn installation_error(cause: io::Error) -> RpcError {
    if cause.kind() == io::ErrorKind::Interrupted && cause.get_ref().is_some() {
        return RpcError {
            code: RpcErrorCode::Conflict,
            message: cause.to_string(),
        };
    }
    let (code, message) = match cause.kind() {
        io::ErrorKind::AlreadyExists
        | io::ErrorKind::Interrupted
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::NotFound => (
            RpcErrorCode::Conflict,
            "skill destination already exists or changed",
        ),
        _ if cause.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            (RpcErrorCode::Conflict, "aliased skill destination")
        }
        _ => (
            RpcErrorCode::Internal,
            "skill installation could not be verified",
        ),
    };
    RpcError {
        code,
        message: message.into(),
    }
}

fn matching_skill_name(bytes: &[u8], name: &str) -> bool {
    skill_name(std::str::from_utf8(bytes).ok().unwrap_or_default()) == Some(name)
}

fn skill_name(text: &str) -> Option<&str> {
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return None;
    }
    let mut found = None;
    for line in lines {
        if line == "---" {
            return found;
        }
        if let Some(value) = line.strip_prefix("name:") {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|quoted| quoted.strip_suffix('"'))
                .or_else(|| {
                    value
                        .strip_prefix('\'')
                        .and_then(|quoted| quoted.strip_suffix('\''))
                })
                .unwrap_or(value);
            if found.replace(value).is_some() {
                return None;
            }
        }
    }
    None
}

/// The description in a SKILL.md: one line, quoted or not, or lines indented
/// below its key, which become one. Empty when it has none.
pub(crate) fn skill_description(text: &str) -> String {
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return String::new();
    }
    let mut lines = lines.take_while(|line| *line != "---").peekable();
    let Some(first) = lines.find_map(|line| line.strip_prefix("description:")) else {
        return String::new();
    };
    let first = first.trim();
    for quote in ['"', '\''] {
        let inner = first.strip_prefix(quote);
        if let Some(inner) = inner.and_then(|inner| inner.strip_suffix(quote)) {
            return inner.to_owned();
        }
    }
    let first = (!matches!(first, "|" | "|-" | "|+" | ">" | ">-" | ">+")).then_some(first);
    let more = std::iter::from_fn(|| {
        lines.next_if(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
    });
    let words = first.into_iter().chain(more.map(str::trim));
    words
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[test]
fn a_skill_describes_itself_on_one_line_or_several() {
    let described = |lines: &str| skill_description(&format!("---\nname: a\n{lines}\n---\nx"));
    assert_eq!(described("description: Fill in forms."), "Fill in forms.");
    assert_eq!(described("description: \"Fill: forms\""), "Fill: forms");
    assert_eq!(
        described("description: >-\n  Fill\n  in\ntags: b"),
        "Fill in"
    );
    assert_eq!(described("description:\n  Fill in"), "Fill in");
    assert_eq!(described("tags: b"), "");
    assert_eq!(skill_description("description: no front matter"), "");
}

fn error(code: RpcErrorCode, message: &str) -> Reply {
    Reply::Error(RpcError {
        code,
        message: message.into(),
    })
}

#[cfg(test)]
#[path = "skill_catalog/phase2_installer_transaction.rs"]
mod phase2_installer_transaction;
