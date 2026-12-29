use super::{Result, shared, updater};
use cate_foundation::{EngineArchiveStage, open_archive_directory};
use flate2::{Compression, write::GzEncoder};
use rustix::fs::{AtFlags, Dir, Mode, OFlags, RenameFlags, open, openat, renameat_with, statat};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};
use tar::{Builder, EntryType, Header};
use updater::{MAX_APP_ARCHIVE_ENTRIES, MAX_UNPACKED_APP_ARCHIVE_BYTES};

const TAR_BLOCK: u64 = 512;
const STAGED_ARCHIVE: &str = "app.tar.gz";
const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

pub(super) fn create(source: &Path, output: &Path) -> Result<String> {
    let name = output
        .file_name()
        .filter(|name| name.as_encoded_bytes().ends_with(b".tar.gz"))
        .ok_or("desktop app archive output must end in .tar.gz")?;
    let output_dir = output
        .parent()
        .ok_or("desktop app archive requires a parent")?;
    let parent = shared(open_archive_directory(output_dir))?;
    match statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Err("desktop app archive output already exists".into()),
        Err(rustix::io::Errno::NOENT) => {}
        Err(error) => return Err(error.into()),
    }
    if !fs::symlink_metadata(source)?.is_dir() {
        return Err("desktop app archive input must be a bundle directory".into());
    }
    let source = source.canonicalize()?;
    if output_dir.canonicalize()?.starts_with(&source) {
        return Err("desktop app archive output must be outside the bundle".into());
    }
    let hash = shared(updater::verified_bundle_hash(&source))?;
    let root = File::from(open(
        &source,
        READ_FLAGS | OFlags::DIRECTORY,
        Mode::empty(),
    )?);
    let stage = shared(EngineArchiveStage::new(output_dir))?;
    let archive_path = stage.directory().join(STAGED_ARCHIVE);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(archive_path)?;
    let mut archive = Archive {
        tar: Builder::new(GzEncoder::new(file, Compression::fast())),
        bytes: 2 * TAR_BLOCK,
        entries: 0,
    };
    archive.append(Path::new(cate_foundation::APP_BUNDLE), root)?;
    let file = archive.tar.into_inner()?.finish()?;
    file.sync_all()?;
    shared(updater::verify_local_app_archive(
        file,
        stage.directory(),
        &hash,
    ))?;
    let stage_directory = shared(open_archive_directory(stage.directory()))?;
    renameat_with(
        &stage_directory,
        STAGED_ARCHIVE,
        &parent,
        name,
        RenameFlags::NOREPLACE,
    )?;
    stage_directory.sync_all()?;
    parent.sync_all()?;
    Ok(hash)
}

struct Archive {
    tar: Builder<GzEncoder<File>>,
    bytes: u64,
    entries: usize,
}

impl Archive {
    fn append(&mut self, path: &Path, file: File) -> Result {
        let metadata = file.metadata()?;
        let mut header = Header::new_ustar();
        header.set_path(path)?;
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        if metadata.is_dir() {
            self.account_for(0)?;
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            header.set_cksum();
            self.tar.append(&header, io::empty())?;

            let mut children = Vec::new();
            for entry in Dir::read_from(&file)? {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." {
                    if children.len() + self.entries == MAX_APP_ARCHIVE_ENTRIES {
                        return Err("desktop app archive has too many members".into());
                    }
                    children.push(OsStr::from_bytes(name).to_owned());
                }
            }
            children.sort_unstable();
            for name in children {
                let child = File::from(openat(&file, &name, READ_FLAGS, Mode::empty())?);
                self.append(&path.join(name), child)?;
            }
        } else if metadata.is_file() {
            self.account_for(metadata.len())?;
            header.set_entry_type(EntryType::Regular);
            header.set_mode(if metadata.permissions().mode() & 0o111 != 0 {
                0o755
            } else {
                0o644
            });
            header.set_size(metadata.len());
            header.set_cksum();
            let mut bytes = file.take(metadata.len());
            self.tar.append(&header, &mut bytes)?;
            if bytes.limit() != 0 || bytes.get_ref().metadata()?.len() != metadata.len() {
                return Err("desktop app archive member changed while reading".into());
            }
        } else {
            return Err("desktop app archive requires regular files and directories".into());
        }
        Ok(())
    }

    fn account_for(&mut self, len: u64) -> Result {
        if len > MAX_UNPACKED_APP_ARCHIVE_BYTES
            || self.bytes + TAR_BLOCK + len.next_multiple_of(TAR_BLOCK)
                > MAX_UNPACKED_APP_ARCHIVE_BYTES
            || self.entries == MAX_APP_ARCHIVE_ENTRIES
        {
            return Err("desktop app archive exceeds its unpacked size or member limit".into());
        }
        self.bytes += TAR_BLOCK + len.next_multiple_of(TAR_BLOCK);
        self.entries += 1;
        Ok(())
    }
}
