//! The checkout's Git remotes, named without their addresses.

use super::{MAX_GIT_METADATA_BYTES, RepositoryRead, error, native, unverifiable};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{MAX_REMOTE_NAME_BYTES, MAX_REMOTES, RepositoryRemote},
};
use std::{collections::BTreeMap, ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};

/// The remotes by name; a folder outside a repository has none.
pub(super) fn read(root: &Path) -> Result<Vec<RepositoryRemote>, RpcError> {
    let Some(source) = RepositoryRead::open(root)? else {
        return Ok(Vec::new());
    };
    let directory = ConfinedDirectory::open(&source.layout.common).map_err(|_| unverifiable())?;
    let bytes = directory
        .read_unaliased(Path::new("config"), MAX_GIT_METADATA_BYTES as usize)
        .map_err(|_| unverifiable())?;
    let config = gix::config::File::from_bytes_no_includes(
        &bytes,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(|_| unverifiable())?;
    // Git fetches from a remote's first address.
    let mut remotes = BTreeMap::<Vec<u8>, Option<Vec<u8>>>::new();
    for section in config.sections_by_name("remote").into_iter().flatten() {
        let Some(name) = section.header().subsection_name() else {
            continue;
        };
        if name.len() > MAX_REMOTE_NAME_BYTES
            || (remotes.len() == MAX_REMOTES && !remotes.contains_key(&name.to_vec()))
        {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "This repository has too many Git remotes or a remote name is too long",
            ));
        }
        let first = remotes.entry(name.to_vec()).or_default();
        if first.is_none() {
            *first = section.body().values("url").first().map(|url| url.to_vec());
        }
    }
    source.verify()?;
    remotes
        .into_iter()
        .map(|(name, address)| {
            Ok(RepositoryRemote {
                name: native(OsStr::from_bytes(&name)).ok_or_else(unverifiable)?,
                github: address
                    .as_deref()
                    .and_then(|address| std::str::from_utf8(address).ok())
                    .and_then(github_name),
            })
        })
        .collect()
}

/// GitHub's page for opening a pull request of `branch` (legacy
/// `compareUrlFor`), when `origin` is on GitHub.
pub(super) fn compare_page(root: &Path, branch: &str) -> Option<String> {
    let origin = read(root).ok()?.into_iter().find(|remote| {
        matches!(&remote.name, cate_protocol::file_rpc::FilePath::Utf8(name) if name == "origin")
    })?;
    let mut page = reqwest::Url::parse("https://github.com").ok()?;
    let name = origin.github?;
    page.path_segments_mut()
        .ok()?
        .extend(name.split('/'))
        .extend(["compare", branch]);
    page.set_query(Some("expand=1"));
    Some(page.into())
}

/// `owner/name` of a github.com address (legacy `githubRepositoryUrl`).
fn github_name(address: &str) -> Option<String> {
    let address = address.trim();
    let after = |prefix: &str| {
        let head = address.get(..prefix.len())?;
        head.eq_ignore_ascii_case(prefix)
            .then(|| &address[prefix.len()..])
    };
    let path = if let Some(rest) = after("https://").or_else(|| after("http://")) {
        let (authority, path) = rest.split_once('/')?;
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        host.eq_ignore_ascii_case("github.com").then_some(path)?
    } else {
        after("ssh://git@github.com/").or_else(|| after("git@github.com:"))?
    };
    let path = path.strip_suffix('/').unwrap_or(path);
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    let valid = |part: &str| {
        (1..=100).contains(&part.len())
            && !matches!(part, "." | "..")
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    (valid(owner) && valid(name)).then(|| format!("{owner}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::{
        super::tests::{fixture, git},
        *,
    };
    use cate_protocol::file_rpc::FilePath;

    #[test]
    fn github_names_come_from_every_address_form_git_accepts() {
        for address in [
            "https://github.com/Org/Repo.git",
            "http://github.com/Org/Repo",
            "https://person:secret@GitHub.com/Org/Repo/",
            "ssh://git@github.com/Org/Repo.git",
            "git@github.com:Org/Repo.git",
        ] {
            assert_eq!(
                github_name(address).as_deref(),
                Some("Org/Repo"),
                "{address}"
            );
        }
        for address in [
            "https://gitlab.com/Org/Repo.git",
            "https://github.com.example.org/Org/Repo",
            "https://example.org/github.com/Org/Repo",
            "https://github.com@example.org/Org/Repo",
            "https://github.com/Org",
            "https://github.com/Org/Repo/extra",
            "/srv/git/repo.git",
            "é",
            "",
        ] {
            assert_eq!(github_name(address), None, "{address}");
        }
    }

    #[test]
    fn remotes_are_listed_by_name_without_their_addresses() {
        let (_fixture, root) = fixture();
        assert_eq!(read(&root).unwrap(), []);
        git(&root, &["init", "--quiet"]);
        assert_eq!(read(&root).unwrap(), []);
        for (name, address) in [
            ("upstream", "https://person:secret@github.com/Org/Repo.git"),
            ("mirror", "https://git.example.org/Org/Repo.git"),
        ] {
            git(&root, &["remote", "add", name, address]);
        }
        git(
            &root,
            &[
                "remote",
                "set-url",
                "--add",
                "upstream",
                "git@github.com:Else/Where.git",
            ],
        );
        let remotes = read(&root).unwrap();
        assert_eq!(
            remotes,
            [("mirror", None), ("upstream", Some("Org/Repo"))].map(|(name, github)| {
                RepositoryRemote {
                    name: FilePath::Utf8(name.into()),
                    github: github.map(Into::into),
                }
            })
        );
        assert!(!serde_json::to_string(&remotes).unwrap().contains("secret"));
    }

    #[test]
    fn a_lone_remote_is_listed_whatever_its_name() {
        for name in ["origin", "upstream"] {
            let (_fixture, root) = fixture();
            git(&root, &["init", "--quiet"]);
            git(
                &root,
                &["remote", "add", name, "git@github.com:Org/Repo.git"],
            );
            assert_eq!(
                read(&root).unwrap(),
                [RepositoryRemote {
                    name: FilePath::Utf8(name.into()),
                    github: Some("Org/Repo".into()),
                }]
            );
        }
    }

    #[test]
    fn too_many_remotes_or_a_long_name_is_an_error() {
        let (_fixture, root) = fixture();
        git(&root, &["init", "--quiet"]);
        let config = root.join(".git/config");
        let original = std::fs::read_to_string(&config).unwrap();
        let with = |names: &mut dyn Iterator<Item = String>| {
            let sections: String = names
                .map(|name| format!("[remote \"{name}\"]\n\turl = /srv/{name}\n"))
                .collect();
            std::fs::write(&config, format!("{original}{sections}")).unwrap();
            read(&root)
        };
        let numbered = |count: usize| (0..count).map(|index| format!("remote-{index}"));
        assert_eq!(with(&mut numbered(MAX_REMOTES)).unwrap().len(), MAX_REMOTES);
        let long = |length: usize| std::iter::once("r".repeat(length));
        assert_eq!(with(&mut long(MAX_REMOTE_NAME_BYTES)).unwrap().len(), 1);
        for refused in [
            with(&mut numbered(MAX_REMOTES + 1)),
            with(&mut long(MAX_REMOTE_NAME_BYTES + 1)),
        ] {
            assert_eq!(refused.unwrap_err().code, RpcErrorCode::ResourceExhausted);
        }
    }

    #[test]
    fn an_unreadable_configuration_is_an_error_not_an_empty_list() {
        let (_fixture, root) = fixture();
        git(&root, &["init", "--quiet"]);
        assert_eq!(read(&root).unwrap(), []);
        std::fs::write(root.join(".git/config"), "[remote \"origin\"\n").unwrap();
        assert!(read(&root).is_err());
    }
}
