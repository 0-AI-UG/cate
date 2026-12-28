//! Where a client can open a file a conversation shows (Electron's `openable`
//! and `files.readable`): a file of the checkout or the workspace where it is,
//! any other as a copy among the checkout's temporary files. Only ids the
//! conversation showed get here.

use super::{
    RpcError,
    files::{Source, read_stored},
};
use crate::checkout_copies::{MAX_BYTES, keep, refused};
use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};

impl Source {
    /// The path to open in a file panel. Blocking.
    pub(crate) fn openable(self) -> Result<String, RpcError> {
        match self {
            Self::Path { file, roots } => openable_path(&file, &roots),
            Self::Stored { plan, id } => {
                let checkout = plan.checkout.clone();
                let bytes = read_stored(&plan, &id)?;
                let name = format!("pasted.{}", extension(&bytes));
                keep(&checkout, &name, &bytes)
            }
        }
    }
}

/// `roots` holds the checkout first.
fn openable_path(file: &Path, roots: &[PathBuf]) -> Result<String, RpcError> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let gone = || refused(format!("{name} is no longer there."));
    // A link counts as what it points to.
    let real = file.canonicalize().map_err(|_| gone())?;
    if !fs::metadata(&real).is_ok_and(|found| found.is_file()) {
        return Err(gone());
    }
    let own = roots
        .iter()
        .any(|root| root.canonicalize().is_ok_and(|root| real.starts_with(root)));
    if own && roots.iter().any(|root| file.starts_with(root)) {
        return file.to_str().map(str::to_owned).ok_or_else(gone);
    }
    let mut bytes = Vec::new();
    fs::File::open(&real)
        .and_then(|found| found.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| gone())?;
    if bytes.len() > MAX_BYTES {
        return Err(refused(format!("{name} is too large to open here.")));
    }
    let checkout = roots.first().ok_or_else(gone)?;
    keep(checkout, &name, &bytes)
}

fn extension(bytes: &[u8]) -> &'static str {
    match bytes {
        [0xff, 0xd8, ..] => "jpg",
        [b'G', b'I', b'F', ..] => "gif",
        [b'R', b'I', b'F', b'F', ..] => "webp",
        _ => "png",
    }
}

#[cfg(test)]
#[path = "openable_tests.rs"]
mod tests;
