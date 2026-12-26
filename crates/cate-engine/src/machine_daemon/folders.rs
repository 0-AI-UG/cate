//! Folders of this computer, listed and made for whoever adds a workspace.
use cate_protocol::machine_folders::{
    FolderFailure, FolderListing, FolderReply, MAX_FOLDERS, MAX_NAME_BYTES, MAX_PATH_BYTES,
};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

pub fn reply(directory: Option<&Path>, create: bool) -> FolderReply {
    if create && directory.is_none_or(|path| path.as_os_str().is_empty()) {
        return FolderReply::Failed {
            kind: FolderFailure::InvalidPath,
        };
    }
    let result = resolve(directory, std::env::home_dir).and_then(|path| {
        if create {
            fs::create_dir_all(&path)?;
            Ok(FolderReply::Created {
                path: display_path(path.canonicalize()?)?,
            })
        } else {
            list(&path)
        }
    });
    result.unwrap_or_else(|error| FolderReply::Failed {
        kind: match error.kind() {
            io::ErrorKind::NotFound => FolderFailure::NotFound,
            io::ErrorKind::NotADirectory | io::ErrorKind::AlreadyExists => {
                FolderFailure::NotDirectory
            }
            io::ErrorKind::PermissionDenied => FolderFailure::Denied,
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => FolderFailure::InvalidPath,
            _ => FolderFailure::Unavailable,
        },
    })
}

fn resolve(
    directory: Option<&Path>,
    home: impl FnOnce() -> Option<PathBuf>,
) -> io::Result<PathBuf> {
    if directory.is_some_and(|path| path.to_str().is_none_or(|text| text.len() > MAX_PATH_BYTES)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported machine path",
        ));
    }
    if let Some(path) = directory.filter(|path| path.is_absolute()) {
        return Ok(path.to_owned());
    }
    let home = home().filter(|home| home.is_absolute()).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "machine home is unavailable")
    })?;
    let relative = directory.unwrap_or(Path::new(""));
    Ok(home.join(relative.strip_prefix("~").unwrap_or(relative)))
}

fn display_path(path: PathBuf) -> io::Result<String> {
    path.into_os_string()
        .into_string()
        .ok()
        .filter(|path| path.len() <= MAX_PATH_BYTES)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unsupported machine path"))
}

fn list(path: &Path) -> io::Result<FolderReply> {
    let directory = path.canonicalize()?;
    let path = display_path(directory.clone())?;
    let mut folders = BTreeSet::new();
    let mut incomplete = false;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if !(kind.is_dir()
            || kind.is_symlink() && fs::metadata(entry.path()).is_ok_and(|target| target.is_dir()))
        {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            incomplete = true;
            continue;
        };
        if name.len() > MAX_NAME_BYTES {
            incomplete = true;
            continue;
        }
        folders.insert((name.starts_with('.'), name));
        if folders.len() > MAX_FOLDERS {
            folders.pop_last();
            incomplete = true;
        }
    }
    Ok(FolderReply::Listed(FolderListing {
        path,
        folders: folders.into_iter().map(|(_, name)| name).collect(),
        incomplete,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_folder_paths_use_the_machine_home_when_relative() {
        let home = || Some(PathBuf::from("/injected/machine/home"));
        for (request, name) in [
            (None, ""),
            (Some("~"), ""),
            (Some("~/repo"), "repo"),
            (Some("repo"), "repo"),
        ] {
            let expected = home().unwrap().join(name);
            assert_eq!(resolve(request.map(Path::new), home).unwrap(), expected);
        }
        assert_eq!(
            resolve(Some(Path::new("/isolated/repo")), || panic!(
                "absolute path needs no home"
            ))
            .unwrap(),
            PathBuf::from("/isolated/repo")
        );
    }
}
