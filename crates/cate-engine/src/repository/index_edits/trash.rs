//! The user's trash: `~/.Trash` on macOS, the freedesktop trash elsewhere.

use rustix::fs::{AtFlags, CWD, RenameFlags, renameat_with, unlinkat};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const MAX_NAMES: u32 = 10_000;

pub(super) struct Trash {
    files: PathBuf,
    /// Where each file came from, for the freedesktop trash.
    info: Option<PathBuf>,
}

impl Trash {
    /// The trash of the user whose login shell has this environment.
    pub(super) fn of(environment: &BTreeMap<String, String>) -> Option<Self> {
        let folder = |name: &str| {
            let path = PathBuf::from(environment.get(name)?);
            path.is_absolute().then_some(path)
        };
        if cfg!(target_os = "macos") {
            return Some(Self {
                files: folder("HOME")?.join(".Trash"),
                info: None,
            });
        }
        let data = folder("XDG_DATA_HOME").or_else(|| Some(folder("HOME")?.join(".local/share")));
        let trash = data?.join("Trash");
        Some(Self {
            files: trash.join("files"),
            info: Some(trash.join("info")),
        })
    }

    /// Move `name` out of `folder` under the name it had at `original`, or
    /// delete it when the trash is on another disk.
    pub(super) fn receive(&self, folder: &File, name: &OsStr, original: &Path) -> io::Result<()> {
        fs::create_dir_all(&self.files)?;
        if let Some(info) = &self.info {
            fs::create_dir_all(info)?;
        }
        for number in 1..=MAX_NAMES {
            let target = numbered(original, number)?;
            let record = match &self.info {
                Some(info) => match write_info(info, &target, original) {
                    Ok(record) => Some(record),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                },
                None => None,
            };
            let moved = renameat_with(
                folder,
                name,
                CWD,
                self.files.join(&target),
                RenameFlags::NOREPLACE,
            );
            if moved.is_ok() {
                return Ok(());
            }
            if let Some(record) = record {
                let _ = fs::remove_file(record);
            }
            match moved {
                Err(rustix::io::Errno::EXIST) => {}
                Err(rustix::io::Errno::XDEV) => {
                    return unlinkat(folder, name, AtFlags::empty()).map_err(Into::into);
                }
                moved => return moved.map_err(Into::into),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

/// `name.ext`, then `name (2).ext`.
fn numbered(original: &Path, number: u32) -> io::Result<OsString> {
    let name = original.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    if number == 1 {
        return Ok(name.to_owned());
    }
    let mut numbered = original.file_stem().unwrap_or(name).to_owned();
    numbered.push(format!(" ({number})"));
    if let Some(extension) = original.extension() {
        numbered.push(".");
        numbered.push(extension);
    }
    Ok(numbered)
}

fn write_info(info: &Path, target: &OsStr, original: &Path) -> io::Result<PathBuf> {
    let mut name = target.to_owned();
    name.push(".trashinfo");
    let path = info.join(name);
    let mut encoded = String::new();
    for byte in original.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(byte) {
            encoded.push(char::from(*byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    let deleted = jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let content = format!("[Trash Info]\nPath={encoded}\nDeletionDate={deleted}\n");
    if let Err(error) = file.write_all(content.as_bytes()) {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_freedesktop_trash_records_where_a_file_came_from() {
        let run = cate_test_support::TestRun::new().unwrap();
        let (files, info) = (run.root().join("files"), run.root().join("info"));
        let trash = Trash {
            files: files.clone(),
            info: Some(info.clone()),
        };
        let folder = run.root().join("folder");
        fs::create_dir(&folder).unwrap();
        for content in ["one", "two"] {
            fs::write(folder.join("taken"), content).unwrap();
            let original = Path::new("/work space/ä.tar.gz");
            trash
                .receive(&File::open(&folder).unwrap(), OsStr::new("taken"), original)
                .unwrap();
        }
        assert_eq!(fs::read(files.join("ä.tar.gz")).unwrap(), b"one");
        assert_eq!(fs::read(files.join("ä.tar (2).gz")).unwrap(), b"two");
        let record = fs::read_to_string(info.join("ä.tar (2).gz.trashinfo")).unwrap();
        assert!(
            record.starts_with("[Trash Info]\nPath=/work%20space/%C3%A4.tar.gz\nDeletionDate="),
            "{record}"
        );
        assert!(!folder.join("taken").exists());
    }
}
