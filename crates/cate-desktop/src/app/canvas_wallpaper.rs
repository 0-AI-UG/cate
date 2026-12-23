//! The canvas wallpaper as managed device data: a chosen image is copied into
//! `canvas-backgrounds/`, named by a hash of its contents, so it survives the
//! source moving. The canvas settings hold the copy's name.

use cate_foundation::{prepare_private_directory, sha256_hex};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const FOLDER: &str = "canvas-backgrounds";
/// Largest accepted wallpaper file.
const MAX_BYTES: u64 = 40 * 1024 * 1024;
const EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// The managed copy `name`; none for anything but a plain file name.
pub(super) fn path(directory: &Path, name: &str) -> Option<PathBuf> {
    let plain = Path::new(name).file_name().is_some_and(|file| file == name);
    plain.then(|| directory.join(FOLDER).join(name))
}

/// Copies the image at `source`; the name of the copy.
pub(super) fn import(directory: &Path, source: &Path) -> io::Result<String> {
    let refused = |reason| io::Error::new(io::ErrorKind::InvalidInput, reason);
    let extension = source
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .filter(|extension| EXTENSIONS.contains(&extension.as_str()))
        .ok_or_else(|| refused("Choose a PNG, JPEG, GIF, WebP or BMP image."))?;
    let file = File::open(source)?;
    if !file.metadata()?.is_file() {
        return Err(refused("It is not a file."));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(refused("It is larger than 40 MB."));
    }
    let name = format!("{}.{extension}", &sha256_hex(&bytes)[..16]);
    let folder = directory.join(FOLDER);
    prepare_private_directory(&folder)?;
    let copy = folder.join(&name);
    if !copy.exists() {
        // Under its own name only once it is whole.
        let partial = folder.join(format!("{name}.{}.partial", std::process::id()));
        let written = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&partial)
            .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
            .and_then(|()| fs::rename(&partial, &copy));
        if let Err(error) = written {
            let _ = fs::remove_file(&partial);
            return Err(error);
        }
    }
    Ok(name)
}

/// Deletes every managed copy but `keep`. A file that stays costs only space.
pub(super) fn prune(directory: &Path, keep: Option<&str>) {
    let Ok(entries) = fs::read_dir(directory.join(FOLDER)) else {
        return;
    };
    for entry in entries.flatten() {
        if keep.is_none_or(|keep| entry.file_name() != keep) {
            let _ = fs::remove_file(entry.path());
        }
    }
}
