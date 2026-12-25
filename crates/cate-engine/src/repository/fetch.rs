use super::{
    GitLayout, MAX_GIT_METADATA_DEPTH, MAX_GIT_METADATA_ENTRIES, RepositoryRead,
    branch_mutation::{
        check_ready, configure_git_mutation_command, git_mutation_command, git_mutation_config,
        run_git_mutation_command,
    },
    consume_metadata_entry, error, metadata_limit,
    pull_request::{GIT_AUTH_WRAPPER, GitHubCredential},
    real_directory, unverifiable,
    user_git::HostedGit,
    user_remote::Transfer,
    verify_metadata_file, verify_read_metadata,
};
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::FetchRemoteRequest};
use gix::bstr::BStr;
use reqwest::Url;
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const DEFAULT_REMOTE: &str = "origin";
const MAX_REFSPECS: usize = 32;
const MAX_REMOTE_URL_BYTES: usize = 4096;
pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(90);

#[cfg(test)]
mod tests;

#[derive(PartialEq, Eq)]
pub(super) struct FetchPlan {
    url: Url,
    mappings: Vec<OsString>,
    remotes: Vec<Vec<u8>>,
}

pub(super) fn fetch(
    root: &Path,
    git: &HostedGit,
    request: FetchRemoteRequest,
    credential: Option<&GitHubCredential>,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git remote name",
        ));
    }
    let deadline = Instant::now() + FETCH_TIMEOUT;
    check_ready(deadline, cancelled)?;
    if let Some(git) = git {
        return Transfer {
            git,
            credential,
            patience: git.patience(),
            cancelled,
        }
        .fetch(root, request.remote.as_deref());
    }
    let remote = request.remote.as_deref().unwrap_or(DEFAULT_REMOTE);
    let read = RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    FetchPlan::prepare(&read, root, remote)?.run(&read, credential, deadline, cancelled)
}

impl FetchPlan {
    pub(super) fn prepare(
        read: &RepositoryRead<'_>,
        root: &Path,
        remote: &str,
    ) -> Result<Self, RpcError> {
        let namespace = format!("refs/remotes/{remote}/");
        let plan = fetch_configuration(read, root, remote, namespace.as_bytes())?;
        read.verify()?;
        verify_destinations(read, namespace.as_bytes())?;
        Ok(plan)
    }

    pub(super) fn tracking_ref(&self, source: &[u8]) -> Result<OsString, RpcError> {
        let mut patterns = Vec::with_capacity(self.mappings.len());
        let mut matched = None;
        for mapping in &self.mappings {
            let mapping = mapping.as_bytes();
            let body = mapping.strip_prefix(b"+").unwrap_or(mapping);
            let mut parts = body.splitn(2, |&byte| byte == b':');
            let from = parts.next().ok_or_else(unsupported_mapping)?;
            let to = parts.next().ok_or_else(unsupported_mapping)?;
            patterns.push((from, to));
            let Some(destination) = mapped_ref(from, source, to) else {
                continue;
            };
            if !valid_pattern(&destination)
                || matched
                    .as_ref()
                    .is_some_and(|previous| previous != &destination)
            {
                return Err(unsupported_mapping());
            }
            matched = Some(destination);
        }
        let destination = matched.ok_or_else(unsupported_mapping)?;
        if patterns.into_iter().any(|(from, to)| {
            mapped_ref(to, &destination, from).is_some_and(|mapped| mapped != source)
        }) {
            return Err(unsupported_mapping());
        }
        Ok(OsString::from_vec(destination))
    }

    fn transport_command(
        &self,
        read: &RepositoryRead<'_>,
        credential: Option<&GitHubCredential>,
    ) -> Result<(Command, String), RpcError> {
        transport_command(read, &self.url, &self.remotes, credential).map_err(|cause| {
            if cause.code == RpcErrorCode::Conflict {
                unsupported_endpoint()
            } else {
                cause
            }
        })
    }

    pub(super) fn run(
        &self,
        read: &RepositoryRead<'_>,
        credential: Option<&GitHubCredential>,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Result<(), RpcError> {
        let (mut command, remote) = self.transport_command(read, credential)?;
        command
            .args([
                "fetch",
                "--quiet",
                "--atomic",
                "--prune",
                "--no-prune-tags",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
                "--no-write-commit-graph",
                "--refmap=",
                "--",
            ])
            .arg(remote)
            .args(&self.mappings);
        run_git_mutation_command(
            command,
            deadline,
            cancelled,
            "Git could not fetch the configured remote. Check the remote endpoint and fetch mappings.",
        )
    }
}

pub(super) fn transport_command(
    read: &RepositoryRead<'_>,
    url: &Url,
    remotes: &[Vec<u8>],
    credential: Option<&GitHubCredential>,
) -> Result<(Command, String), RpcError> {
    let protocol = if url.scheme() == "file" {
        "protocol.file.allow=always"
    } else {
        "protocol.https.allow=always"
    };
    let authorization = credential.and_then(|credential| {
        credential
            .https_remote_for(url)
            .map(|remote| (credential, remote))
    });
    let remote = authorization
        .as_ref()
        .map_or(url.as_str(), |(_, remote)| remote);
    if remotes.iter().any(|name| name == remote.as_bytes()) {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git remote name shadows the verified URL",
        ));
    }
    let mut command = if authorization.is_some() {
        let mut wrapper = Command::new("/bin/sh");
        wrapper.args(["-c", GIT_AUTH_WRAPPER, "cate-git", "/usr/bin/git"]);
        configure_git_mutation_command(read, wrapper)
    } else {
        git_mutation_command(read)
    };
    command.env("GIT_ASKPASS", "/usr/bin/false").args([
        "-c",
        protocol,
        "-c",
        "credential.helper=",
        "-c",
        "http.proxy=",
        "-c",
        "http.followRedirects=false",
        "-c",
        "http.sslVerify=true",
        "-c",
        "transfer.bundleURI=false",
    ]);
    if let Some((credential, remote)) = &authorization {
        credential.configure_git(&mut command, remote)?;
    }
    Ok((command, remote.to_owned()))
}

fn mapped_ref(pattern: &[u8], reference: &[u8], output: &[u8]) -> Option<Vec<u8>> {
    let Some(star) = pattern.iter().position(|&byte| byte == b'*') else {
        return (pattern == reference).then(|| output.to_vec());
    };
    let value = reference
        .strip_prefix(&pattern[..star])?
        .strip_suffix(&pattern[star + 1..])?;
    let star = output.iter().position(|&byte| byte == b'*')?;
    Some([&output[..star], value, &output[star + 1..]].concat())
}

fn fetch_configuration(
    read: &RepositoryRead<'_>,
    root: &Path,
    remote: &str,
    namespace: &[u8],
) -> Result<FetchPlan, RpcError> {
    let forbidden = ["credential", "http", "url", "protocol"];
    let common =
        fetch_config(&read.layout.common, "config", true, &forbidden)?.ok_or_else(unverifiable)?;
    let worktree = fetch_config(&read.layout.admin, "config.worktree", false, &forbidden)?;
    let active_worktree = common
        .boolean("extensions.worktreeConfig")
        .map_err(|_| unverifiable())?
        .unwrap_or(false);
    let mut remotes = Vec::new();
    let mut raw_url = None;
    let mut mappings = Vec::new();
    for config in std::iter::once(&common).chain(worktree.as_ref().filter(|_| active_worktree)) {
        if config
            .sections_by_name("fetch")
            .into_iter()
            .flatten()
            .any(|section| !section.body().values("bundleURI").is_empty())
        {
            return Err(unsupported_endpoint());
        }
        for section in config.sections_by_name("remote").into_iter().flatten() {
            let Some(name) = section.header().subsection_name() else {
                continue;
            };
            let name: &[u8] = name.as_ref();
            remotes.push(name.to_vec());
            if name != remote.as_bytes() {
                if namespace_overlaps(name, remote.as_bytes()) {
                    return Err(unsupported_mapping());
                }
                continue;
            }
            for value in section.body().values("url") {
                if raw_url.replace(value.to_vec()).is_some() {
                    return Err(unsupported_endpoint());
                }
            }
            for value in section.body().values("fetch") {
                if mappings.len() == MAX_REFSPECS {
                    return Err(metadata_limit());
                }
                validate_mapping(value.as_ref(), namespace)?;
                mappings.push(OsString::from_vec(value.to_vec()));
            }
        }
    }
    let url = endpoint(root, raw_url.as_deref().ok_or_else(unsupported_endpoint)?)?;
    if remotes.iter().any(|name| name == url.as_str().as_bytes()) {
        return Err(unsupported_endpoint());
    }
    if mappings.is_empty() {
        return Err(unsupported_mapping());
    }
    Ok(FetchPlan {
        url,
        mappings,
        remotes,
    })
}

fn namespace_overlaps(left: &[u8], right: &[u8]) -> bool {
    let (prefix, name) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    let (first, rest) = name.split_at(prefix.len());
    first.eq_ignore_ascii_case(prefix) && (rest.is_empty() || rest.starts_with(b"/"))
}

fn validate_mapping(value: &[u8], namespace: &[u8]) -> Result<(), RpcError> {
    let mapping = value.strip_prefix(b"+").unwrap_or(value);
    let mut parts = mapping.split(|byte| *byte == b':');
    let (Some(source), Some(destination), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(unsupported_mapping());
    };
    let source_stars = source.iter().filter(|&&byte| byte == b'*').count();
    let destination_stars = destination.iter().filter(|&&byte| byte == b'*').count();
    if !source.starts_with(b"refs/heads/")
        || !destination.starts_with(namespace)
        || source_stars > 1
        || source_stars != destination_stars
        || !valid_pattern(source)
        || !valid_pattern(destination)
    {
        return Err(unsupported_mapping());
    }
    Ok(())
}

fn valid_pattern(pattern: &[u8]) -> bool {
    let reference: Vec<_> = pattern
        .iter()
        .map(|&byte| if byte == b'*' { b'x' } else { byte })
        .collect();
    gix::validate::reference::name(BStr::new(&reference)).is_ok()
        && reference.split(|&byte| byte == b'/').all(|component| {
            gix::validate::path::component(
                BStr::new(component),
                None,
                gix::validate::path::component::Options {
                    protect_hfs: true,
                    protect_ntfs: true,
                    protect_windows: false,
                },
            )
            .is_ok()
        })
}

pub(super) fn endpoint(root: &Path, raw: &[u8]) -> Result<Url, RpcError> {
    if raw.is_empty() || raw.len() > MAX_REMOTE_URL_BYTES || raw.iter().any(u8::is_ascii_control) {
        return Err(unsupported_endpoint());
    }
    if let Ok(value) = std::str::from_utf8(raw)
        && let Ok(url) = Url::parse(value)
    {
        if url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
        {
            return Ok(url);
        }
        if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
            return Err(unsupported_endpoint());
        }
        let path = url.to_file_path().map_err(|_| unsupported_endpoint())?;
        return local_endpoint(root, path);
    }
    local_endpoint(root, root.join(OsStr::from_bytes(raw)))
}

fn local_endpoint(root: &Path, path: PathBuf) -> Result<Url, RpcError> {
    if !path.starts_with(root)
        || path == root
        || path.canonicalize().map_err(|_| unsupported_endpoint())? != path
    {
        return Err(unsupported_endpoint());
    }
    bare_repository(&path)?;
    Url::from_file_path(path).map_err(|_| unsupported_endpoint())
}

pub(super) fn bare_repository(path: &Path) -> Result<gix::Repository, RpcError> {
    let identity = real_directory(path)
        .map_err(|_| unsupported_endpoint())?
        .ok_or_else(unsupported_endpoint)?;
    let layout = GitLayout {
        admin: path.to_owned(),
        common: path.to_owned(),
        admin_identity: identity,
        common_identity: identity,
    };
    for name in [".git", "commondir", "gitdir", "config.worktree"] {
        match fs::symlink_metadata(path.join(name)) {
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(unsupported_endpoint()),
        }
    }
    verify_metadata_file(&path.join("HEAD"))?;
    verify_read_metadata(&layout)?;
    fetch_config(
        path,
        "config",
        true,
        &["credential", "http", "url", "protocol", "uploadpack"],
    )?;
    let repo =
        gix::open_opts(path, gix::open::Options::isolated()).map_err(|_| unsupported_endpoint())?;
    if repo.workdir().is_some() || repo.git_dir() != path || repo.common_dir() != path {
        return Err(unsupported_endpoint());
    }
    Ok(repo)
}

fn fetch_config(
    root: &Path,
    name: &str,
    required: bool,
    forbidden: &[&str],
) -> Result<Option<gix::config::File>, RpcError> {
    git_mutation_config(root, name, required, forbidden).map_err(|cause| {
        if cause.code == RpcErrorCode::Conflict {
            error(
                RpcErrorCode::Conflict,
                "Git fetch requires configuration without includes or custom transport settings",
            )
        } else {
            cause
        }
    })
}

fn verify_destinations(read: &RepositoryRead<'_>, namespace: &[u8]) -> Result<(), RpcError> {
    let references = read.repo.references().map_err(|_| unverifiable())?;
    let mut budget = MAX_GIT_METADATA_ENTRIES;
    for reference in references.remote_branches().map_err(|_| unverifiable())? {
        consume_metadata_entry(&mut budget)?;
        let reference = reference.map_err(|_| unverifiable())?;
        let name = reference.name().as_bstr();
        if name
            .get(..namespace.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(namespace))
            && !name.starts_with(namespace)
        {
            return Err(unsupported_mapping());
        }
        if name.starts_with(namespace)
            && let gix::refs::TargetRef::Symbolic(target) = reference.target()
            && !target.as_bstr().starts_with(namespace)
        {
            return Err(unsupported_mapping());
        }
    }
    // Git appends to existing reflogs when updating refs. Ref metadata validation
    // alone does not check those paths for aliases.
    let namespace = namespace.strip_suffix(b"/").ok_or_else(unverifiable)?;
    let mut logs = read.layout.common.join("logs");
    if real_directory(&logs).map_err(|_| unverifiable())?.is_none() {
        return Ok(());
    }
    for component in namespace.split(|&byte| byte == b'/') {
        logs.push(OsStr::from_bytes(component));
        if real_directory(&logs).map_err(|_| unverifiable())?.is_none() {
            return Ok(());
        }
    }
    verify_log_tree(&logs, 0, &mut budget)
}

fn verify_log_tree(path: &Path, depth: usize, budget: &mut usize) -> Result<(), RpcError> {
    if depth > MAX_GIT_METADATA_DEPTH {
        return Err(metadata_limit());
    }
    for entry in fs::read_dir(path).map_err(|_| unverifiable())? {
        consume_metadata_entry(budget)?;
        let entry = entry.map_err(|_| unverifiable())?;
        let metadata = fs::symlink_metadata(entry.path()).map_err(|_| unverifiable())?;
        if metadata.is_dir() {
            verify_log_tree(&entry.path(), depth + 1, budget)?;
        } else if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(unverifiable());
        }
    }
    Ok(())
}

fn unsupported_endpoint() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git fetch requires one anonymous HTTPS URL or a confined bare repository",
    )
}

fn unsupported_mapping() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git fetch mappings must stay within the selected remote's branch namespace",
    )
}
