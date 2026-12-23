//! Copies of files and folders inside one directory capability.

use super::{ConfinedDirectory, entry_components, open_exact_file};
use cap_std::fs::{Dir, MetadataExt};
#[cfg(target_vendor = "apple")]
use rustix::fs::{CloneFlags, fclonefileat};
use rustix::fs::{Mode, OFlags, mkdirat, openat};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

impl ConfinedDirectory {
    /// Copies a file, or a folder with everything in it, into `folder` under
    /// the first free name, which is the answer. Links are copied as links.
    /// What was copied before a failure is removed again.
    pub fn copy_entry(&self, source: &Path, folder: &Path) -> io::Result<PathBuf> {
        self.validate_capture_path(source)?;
        if folder.starts_with(source) {
            return Err(into_itself());
        }
        let (parent, name) = entry_components(source)?;
        let from = self.listing_directory(parent, true)?;
        let into = self.open_mutation_parent(folder)?;
        let same_folder = into.identity == identity(&from)?;
        for attempt in 1.. {
            let copy = free_name(name, same_folder, attempt);
            match copy_item(&from, name, &into.directory, &copy, None) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
                Ok(()) => {
                    into.validate()?;
                    let folder = (folder != Path::new(".")).then_some(folder);
                    return Ok(folder.unwrap_or(Path::new("")).join(copy));
                }
            }
        }
        unreachable!("a directory holds fewer names than there are attempts")
    }
}

/// The name of the `attempt`th try: `a copy.txt` beside the original, else
/// `a.txt` and then `a (2).txt`.
pub(super) fn free_name(name: &OsStr, same_folder: bool, attempt: usize) -> OsString {
    let name = name.as_bytes();
    let dot = name.iter().rposition(|byte| *byte == b'.').unwrap_or(0);
    let (stem, extension) = name.split_at(if dot == 0 { name.len() } else { dot });
    let mark = match (same_folder, attempt) {
        (true, 1) => " copy".into(),
        (true, _) => format!(" copy {attempt}"),
        (false, 1) => String::new(),
        (false, _) => format!(" ({attempt})"),
    };
    OsString::from_vec([stem, mark.as_bytes(), extension].concat())
}

fn into_itself() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "A folder cannot be copied into itself.",
    )
}

/// `copied` is the folder this copy makes, which must not be copied itself.
fn copy_item(
    from: &Dir,
    name: &OsStr,
    to: &Dir,
    copy: &OsStr,
    copied: Option<(u64, u64)>,
) -> io::Result<()> {
    let metadata = from.symlink_metadata(name)?;
    if metadata.is_dir() {
        if copied == Some((metadata.dev(), metadata.ino())) {
            return Err(into_itself());
        }
        mkdirat(to, copy, mode(&metadata, 0o700))?;
        copy_contents(from, name, to, copy, copied).inspect_err(|_| drop(to.remove_dir_all(copy)))
    } else if metadata.is_symlink() {
        to.symlink_contents(from.read_link_contents(name)?, copy)
    } else if metadata.is_file() {
        let mut original = open_exact_file(from, name)?;
        if !original.metadata()?.is_file() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // Shares the blocks where the volume can, whatever the size.
        #[cfg(target_vendor = "apple")]
        match fclonefileat(&original, to, copy, CloneFlags::empty()) {
            Ok(()) => return Ok(()),
            Err(rustix::io::Errno::NOTSUP | rustix::io::Errno::XDEV) => {}
            Err(error) => return Err(error.into()),
        }
        let mut written = File::from(openat(
            to,
            copy,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode(&metadata, 0o600),
        )?);
        io::copy(&mut original, &mut written)
            .map(drop)
            .inspect_err(|_| drop(to.remove_file(copy)))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Only files and folders can be copied.",
        ))
    }
}

fn copy_contents(
    from: &Dir,
    name: &OsStr,
    to: &Dir,
    copy: &OsStr,
    copied: Option<(u64, u64)>,
) -> io::Result<()> {
    let from = open_folder(from, name)?;
    let to = open_folder(to, copy)?;
    let copied = match copied {
        Some(copied) => copied,
        None => identity(&to)?,
    };
    for entry in from.entries()? {
        let name = entry?.file_name();
        copy_item(&from, &name, &to, &name, Some(copied))?;
    }
    Ok(())
}

fn open_folder(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = openat(parent, name, flags, Mode::empty())?;
    Ok(Dir::from_std_file(File::from(folder)))
}

fn identity(directory: &Dir) -> io::Result<(u64, u64)> {
    let metadata = directory.dir_metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

/// The permissions of a copy. Its owner can always write and open it.
fn mode(original: &cap_std::fs::Metadata, owner: u32) -> Mode {
    Mode::from_raw_mode((original.mode() & 0o777 | owner) as _)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn copies_take_the_first_free_name() {
        let names = |name: &str, same| {
            [1, 2, 3].map(|attempt| {
                free_name(name.as_ref(), same, attempt)
                    .into_string()
                    .unwrap()
            })
        };
        assert_eq!(
            names("a.txt", true),
            ["a copy.txt", "a copy 2.txt", "a copy 3.txt"]
        );
        assert_eq!(names("a.txt", false), ["a.txt", "a (2).txt", "a (3).txt"]);
        assert_eq!(names(".env", false), [".env", ".env (2)", ".env (3)"]);
        assert_eq!(names("src", true), ["src copy", "src copy 2", "src copy 3"]);
    }

    #[test]
    fn a_folder_is_copied_whole_and_never_into_itself() {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap().join("root");
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::create_dir(root.join("other")).unwrap();
        fs::write(root.join("src/deep/run.sh"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(
            root.join("src/deep/run.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        symlink("/nowhere", root.join("src/link")).unwrap();
        let directory = ConfinedDirectory::open(&root).unwrap();
        let copy =
            |source: &str, folder: &str| directory.copy_entry(Path::new(source), Path::new(folder));

        assert_eq!(copy("src", ".").unwrap(), Path::new("src copy"));
        assert_eq!(copy("src", "other").unwrap(), Path::new("other/src"));
        assert_eq!(copy("src", "other").unwrap(), Path::new("other/src (2)"));
        for folder in ["src copy", "other/src", "other/src (2)"] {
            let folder = root.join(folder);
            let script = folder.join("deep/run.sh");
            assert_eq!(fs::read(&script).unwrap(), b"#!/bin/sh\n");
            assert_eq!(
                fs::metadata(script).unwrap().permissions().mode() & 0o777,
                0o755
            );
            assert_eq!(
                fs::read_link(folder.join("link")).unwrap(),
                Path::new("/nowhere")
            );
        }

        for folder in ["src", "src/deep"] {
            let error = copy("src", folder).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(!root.join(folder).join("src").exists());
        }
        assert!(copy("../outside", ".").is_err());
        assert!(copy("src/link", "link").is_err());
    }
}
