use cate_foundation::{ConfinedDirectory, FileContentVersion};
use cate_protocol::{RpcError, RpcErrorCode};
use gix::{
    attrs::{
        Search, StateRef,
        search::{MetadataCollection, Outcome},
    },
    bstr::ByteSlice,
    filter::{Pipeline, plumbing::pipeline::convert::ToGitOutcome},
    glob::pattern::Case,
    index::{State, entry::Mode},
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, Metadata},
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    sync::atomic::AtomicBool,
};

use crate::repository::{
    MAX_GIT_METADATA_BYTES, MAX_GIT_METADATA_DEPTH, RepositoryRead, error, unverifiable,
    user_git::UserGit, valid_repository_path,
};

const MAX_WORKING_BYTES: usize = 16 * 1024 * 1024;
const MAX_ATTRIBUTES_BYTES: usize = 64 * 1024;

pub(super) struct Working {
    pub(super) bytes: Vec<u8>,
    pub(super) mode: Mode,
    pub(super) raw_id: gix::ObjectId,
    /// The file itself, before any conversion.
    pub(super) raw: FileContentVersion,
    pub(super) observation: [u8; 32],
    pub(super) identity: (u64, u64),
}

pub(super) enum WorkingCapture {
    Present(Working),
    Missing {
        parent: (u64, u64),
        observation: [u8; 32],
    },
}

/// Converts a working file the way the user's Git stores it.
pub(super) struct Conversion<'a> {
    pub(super) git: &'a UserGit,
    pub(super) index: Option<&'a [u8]>,
    pub(super) cancelled: &'a AtomicBool,
}

/// The working file as Stage stores it: converted by the user's Git, or by
/// the built-in conversions alone on a host without a login shell.
pub(super) fn capture(
    read: &RepositoryRead<'_>,
    path: &[u8],
    conversion: Option<&Conversion<'_>>,
) -> Result<Option<Working>, RpcError> {
    match capture_mode(read, path, false, conversion)? {
        Some(WorkingCapture::Present(working)) => Ok(Some(working)),
        _ => Ok(None),
    }
}

/// What only Git itself can stage: a symbolic link, or a file too large to
/// hold in memory. Its identity, size and times stand for its content, as they
/// do in the Git index.
pub(super) fn capture_native(
    read: &RepositoryRead<'_>,
    path: &[u8],
) -> Result<Option<[u8; 32]>, RpcError> {
    if !valid_repository_path(path) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git working path",
        ));
    }
    let native = Path::new(OsStr::from_bytes(path));
    let checkout = ConfinedDirectory::open(read.root).map_err(capture_error)?;
    let metadata = match fs::symlink_metadata(read.root.join(native)) {
        Ok(metadata) => metadata,
        // `capture` tells a deleted file from an unreadable one.
        Err(_) => return Ok(None),
    };
    let link = metadata.is_symlink();
    if !link && !(metadata.is_file() && metadata.len() > MAX_WORKING_BYTES as u64) {
        return Ok(None);
    }
    let parent = native
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    checkout
        .unaliased_directory_identity(parent)
        .map_err(capture_error)?;
    let mut proof = Sha256::new();
    proof.update(b"cate-git-native-file-v1");
    for value in [metadata.dev(), metadata.ino(), metadata.len()] {
        proof.update(value.to_le_bytes());
    }
    proof.update(metadata.mode().to_le_bytes());
    for value in [
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    ] {
        proof.update(value.to_le_bytes());
    }
    if link {
        let target = fs::read_link(read.root.join(native)).map_err(capture_error)?;
        field(&mut proof, target.as_os_str().as_bytes());
    }
    read.verify()?;
    Ok(Some(proof.finalize().into()))
}

/// The working file Discard replaces on a host without a login shell. It has
/// to be stored and checked out without any conversion.
pub(super) fn capture_discarded(
    read: &RepositoryRead<'_>,
    path: &[u8],
) -> Result<WorkingCapture, RpcError> {
    capture_mode(read, path, true, None)?.ok_or_else(unverifiable)
}

fn capture_mode(
    read: &RepositoryRead<'_>,
    path: &[u8],
    discarded: bool,
    conversion: Option<&Conversion<'_>>,
) -> Result<Option<WorkingCapture>, RpcError> {
    if !valid_repository_path(path) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git working path",
        ));
    }
    let native = Path::new(OsStr::from_bytes(path));
    if native.components().count() > MAX_GIT_METADATA_DEPTH {
        return Err(size_limit());
    }
    let checkout = ConfinedDirectory::open(read.root).map_err(capture_error)?;
    let limit = if discarded {
        cate_protocol::repository_rpc::MAX_DIFF_SIDE_BYTES
    } else {
        MAX_WORKING_BYTES
    };
    let captured = capture_file(&checkout, native, limit)?;
    let metadata = captured.as_ref().map(|(_, metadata)| metadata);
    let missing_parent = match metadata {
        Some(_) => None,
        None if discarded => Some(absent_parent(&checkout, native)?),
        None => {
            read.verify()?;
            return Ok(None);
        }
    };
    if discarded
        && metadata.is_some_and(|metadata| metadata.nlink() != 1 || metadata.mode() & 0o7000 != 0)
    {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "Discard requires a regular file with one link and ordinary permissions",
        ));
    }
    if let (Some(conversion), Some((raw, metadata))) = (conversion, &captured) {
        let working = convert(read, &checkout, path, raw, metadata, conversion)?;
        return Ok(Some(WorkingCapture::Present(working)));
    }
    let repo = &read.repo;
    let index = repo.index_or_empty().map_err(|_| unverifiable())?;
    let config = repo.config_snapshot();
    let configuration = config.plumbing();
    if ["include", "includeIf"].into_iter().any(|name| {
        configuration
            .sections_by_name(name)
            .into_iter()
            .flatten()
            .any(|section| section.value("path").is_some())
    }) || configuration
        .string_filter("core.attributesFile", |meta| {
            meta.source != gix::config::Source::Api
        })
        .is_some()
    {
        return Err(unsupported_clean());
    }
    let flag = |name: &str, default| {
        config
            .try_boolean(name)
            .map(|value| value.unwrap_or(default))
            .map_err(|_| unverifiable())
    };
    let file_mode = flag("core.fileMode", true)?;
    let case = if flag("core.ignoreCase", false)? {
        Case::Fold
    } else {
        Case::Sensitive
    };
    let previous = index.entry_by_path(path.as_bstr());
    let executable = if file_mode {
        metadata.is_some_and(|metadata| metadata.mode() & 0o100 != 0)
    } else {
        previous.is_some_and(|entry| entry.mode == Mode::FILE_EXECUTABLE)
    };
    let mode = if executable {
        Mode::FILE_EXECUTABLE
    } else {
        Mode::FILE
    };

    let mut proof = Sha256::new();
    proof.update(b"cate-git-working-blob-v1");
    if let Some((raw, metadata)) = &captured {
        for value in [metadata.dev(), metadata.ino(), u64::from(metadata.mode())] {
            proof.update(value.to_le_bytes());
        }
        if discarded {
            proof.update(metadata.ctime().to_le_bytes());
            proof.update(metadata.ctime_nsec().to_le_bytes());
        }
        proof.update(mode.bits().to_le_bytes());
        field(&mut proof, raw);
    } else {
        proof.update(b"missing\0");
    }
    let common = ConfinedDirectory::open(&read.layout.common).map_err(capture_error)?;
    let admin = ConfinedDirectory::open(&read.layout.admin).map_err(capture_error)?;
    for (directory, path) in [
        (&common, Path::new("config")),
        (&admin, Path::new("config.worktree")),
    ] {
        let config = capture_file(directory, path, MAX_GIT_METADATA_BYTES as usize)?;
        optional_field(
            &mut proof,
            config.as_ref().map(|(bytes, _)| bytes.as_slice()),
        );
    }
    let attrs = attributes(read, &checkout, &common, &index, native, &mut proof)?;
    let matches = |name| {
        let mut result = Outcome::default();
        result.initialize_with_selection(&attrs.1, [name]);
        attrs
            .0
            .pattern_matching_relative_path(path.as_bstr(), case, Some(false), &mut result);
        result.iter_selected().any(|matched| {
            !matches!(
                matched.assignment.state,
                StateRef::Unset | StateRef::Unspecified
            )
        })
    };
    if matches("filter") || matches("working-tree-encoding") {
        return Err(unsupported_clean());
    }
    if discarded
        && (flag("core.autoCRLF", false).map_err(|_| unsupported_clean())?
            || configuration.string_filter("core.eol", |_| true).is_some()
            || ["text", "crlf", "eol", "ident"].into_iter().any(matches))
    {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "Discard requires identity working-file conversion",
        ));
    }

    let Some((raw, metadata)) = captured else {
        let parent = missing_parent.ok_or_else(unverifiable)?;
        if absent_parent(&checkout, native)? != parent {
            return Err(unverifiable());
        }
        read.verify()?;
        return Ok(Some(WorkingCapture::Missing {
            parent,
            observation: proof.finalize().into(),
        }));
    };
    let raw_id = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &raw)
        .map_err(|_| unverifiable())?;
    let raw_version = FileContentVersion::of(&raw);
    let cleaned = if discarded {
        raw
    } else {
        let mut options = Pipeline::options(repo).map_err(|_| unsupported_clean())?;
        // The selected path was checked above. No repository command can be
        // invoked by this detached primitive, including through future drivers.
        options.drivers.clear();
        let mut pipeline =
            gix::filter::plumbing::Pipeline::new(Default::default(), repo.object_hash(), options);
        match pipeline
            .convert_to_git(
                io::Cursor::new(raw),
                native,
                &mut |path, outcome| {
                    outcome.initialize_with_selection(
                        &attrs.1,
                        [
                            "crlf",
                            "ident",
                            "filter",
                            "eol",
                            "text",
                            "working-tree-encoding",
                        ],
                    );
                    attrs
                        .0
                        .pattern_matching_relative_path(path, case, Some(false), outcome);
                },
                &mut |output| {
                    let Some(previous) = previous else {
                        return Ok(None);
                    };
                    if !matches!(previous.mode, Mode::FILE | Mode::FILE_EXECUTABLE) {
                        return Ok(None);
                    }
                    let blob = repo.find_blob(previous.id)?;
                    output.extend_from_slice(&blob.data);
                    Ok(Some(()))
                },
            )
            .map_err(|_| unsupported_clean())?
        {
            ToGitOutcome::Unchanged(reader) => reader.into_inner(),
            ToGitOutcome::Buffer(bytes) => bytes.to_owned(),
            ToGitOutcome::Process(_) => return Err(unsupported_clean()),
        }
    };
    if cleaned.len() > MAX_WORKING_BYTES {
        return Err(size_limit());
    }
    field(&mut proof, &cleaned);
    read.verify()?;
    Ok(Some(WorkingCapture::Present(Working {
        bytes: cleaned,
        mode,
        raw_id,
        raw: raw_version,
        observation: proof.finalize().into(),
        identity: (metadata.dev(), metadata.ino()),
    })))
}

fn convert(
    read: &RepositoryRead<'_>,
    checkout: &ConfinedDirectory,
    path: &[u8],
    raw: &[u8],
    metadata: &Metadata,
    conversion: &Conversion<'_>,
) -> Result<Working, RpcError> {
    let (bytes, mode) = super::shadow::converted(
        conversion.git,
        read,
        conversion.index,
        &[path],
        MAX_WORKING_BYTES,
        conversion.cancelled,
    )?
    .pop()
    .ok_or_else(unverifiable)?;
    // Git read the file itself. It has to be the one captured here.
    let stamp = |metadata: &Metadata| {
        (
            metadata.dev(),
            metadata.ino(),
            metadata.mode(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    };
    let native = Path::new(OsStr::from_bytes(path));
    if capture_file(checkout, native, MAX_WORKING_BYTES)?
        .is_none_or(|(again, after)| again != raw || stamp(&after) != stamp(metadata))
    {
        return Err(unverifiable());
    }
    read.verify()?;
    let raw_id = gix::objs::compute_hash(read.repo.object_hash(), gix::objs::Kind::Blob, raw)
        .map_err(|_| unverifiable())?;
    let mut proof = Sha256::new();
    proof.update(b"cate-git-converted-blob-v1");
    for value in [metadata.dev(), metadata.ino(), u64::from(metadata.mode())] {
        proof.update(value.to_le_bytes());
    }
    proof.update(mode.bits().to_le_bytes());
    field(&mut proof, raw);
    field(&mut proof, &bytes);
    Ok(Working {
        bytes,
        mode,
        raw_id,
        raw: FileContentVersion::of(raw),
        observation: proof.finalize().into(),
        identity: (metadata.dev(), metadata.ino()),
    })
}

fn absent_parent(checkout: &ConfinedDirectory, path: &Path) -> Result<(u64, u64), RpcError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let identity = checkout
        .unaliased_directory_identity(parent)
        .map_err(capture_error)?;
    if !checkout
        .unaliased_entry_missing(path)
        .map_err(capture_error)?
        || checkout
            .unaliased_directory_identity(parent)
            .map_err(capture_error)?
            != identity
    {
        return Err(unverifiable());
    }
    Ok(identity)
}

fn attributes(
    read: &RepositoryRead<'_>,
    checkout: &ConfinedDirectory,
    common: &ConfinedDirectory,
    index: &State,
    path: &Path,
    proof: &mut Sha256,
) -> Result<(Search, MetadataCollection), RpcError> {
    let mut search = Search::default();
    let mut collection = MetadataCollection::default();
    add_attributes(
        &mut search,
        &mut collection,
        b"[attr]binary -diff -merge -text\n",
        Path::new("built-in"),
        None,
        true,
    )?;
    let parents: Vec<_> = path.ancestors().skip(1).collect();
    for dir in parents.into_iter().rev() {
        let file = dir.join(".gitattributes");
        let contents = match capture_file(checkout, &file, MAX_ATTRIBUTES_BYTES)? {
            Some((bytes, _)) => Some(bytes),
            None => index
                .entry_by_path(file.as_os_str().as_bytes().as_bstr())
                .map(|entry| -> Result<_, RpcError> {
                    if !matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE) {
                        return Err(unsupported_clean());
                    }
                    let blob = read.repo.find_blob(entry.id).map_err(|_| unverifiable())?;
                    if blob.data.len() > MAX_ATTRIBUTES_BYTES {
                        return Err(size_limit());
                    }
                    Ok(blob.data.to_owned())
                })
                .transpose()?,
        };
        optional_field(proof, contents.as_deref());
        if let Some(bytes) = contents {
            add_attributes(
                &mut search,
                &mut collection,
                &bytes,
                &file,
                Some(Path::new("")),
                dir.as_os_str().is_empty(),
            )?;
        }
    }
    let info = Path::new("info/attributes");
    let common_attributes = capture_file(common, info, MAX_ATTRIBUTES_BYTES)?;
    optional_field(
        proof,
        common_attributes
            .as_ref()
            .map(|(bytes, _)| bytes.as_slice()),
    );
    if let Some((bytes, _)) = common_attributes {
        add_attributes(&mut search, &mut collection, &bytes, info, None, true)?;
    }
    Ok((search, collection))
}

fn add_attributes(
    search: &mut Search,
    collection: &mut MetadataCollection,
    bytes: &[u8],
    path: &Path,
    relative_root: Option<&Path>,
    allow_macros: bool,
) -> Result<(), RpcError> {
    // Gix internally tolerates malformed attribute assignments. Treat them
    // as an unverifiable clean policy rather than guessing at stored bytes.
    for line in gix::attrs::parse(bytes) {
        let (_, assignments, _) = line.map_err(|_| unsupported_clean())?;
        for assignment in assignments {
            assignment.map_err(|_| unsupported_clean())?;
        }
    }
    search
        .add_patterns_buffer(
            bytes,
            path.to_owned(),
            relative_root,
            collection,
            allow_macros,
        )
        .map_err(capture_error)
}

fn capture_file(
    directory: &ConfinedDirectory,
    path: &Path,
    limit: usize,
) -> Result<Option<(Vec<u8>, Metadata)>, RpcError> {
    match directory.read_unaliased_with_metadata(path, limit) {
        Ok(observed) => Ok(Some(observed)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A removed ancestor also establishes absence, but a symlink
            // or an inaccessible directory never counts as a deletion.
            for missing in path
                .ancestors()
                .take_while(|path| !path.as_os_str().is_empty())
            {
                match directory.unaliased_entry_missing(missing) {
                    Ok(true) => return Ok(None),
                    Ok(false) => return Err(unverifiable()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(capture_error(error)),
                }
            }
            Err(unverifiable())
        }
        Err(error) => Err(capture_error(error)),
    }
}

fn optional_field(hash: &mut Sha256, bytes: Option<&[u8]>) {
    hash.update([u8::from(bytes.is_some())]);
    if let Some(bytes) = bytes {
        field(hash, bytes);
    }
}

fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn capture_error(cause: io::Error) -> RpcError {
    if cause.kind() == io::ErrorKind::InvalidData {
        size_limit()
    } else {
        unverifiable()
    }
}

fn size_limit() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "Git working blob or attributes exceeds its limit",
    )
}

fn unsupported_clean() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git working file requires an unsupported clean policy",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::tests::{fixture, git};
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn captures_precedence_and_git_clean_bytes_with_exact_file_mode() {
        let (_fixture, root) = fixture();
        git(&root, &["init", "-q"]);
        git(&root, &["config", "core.autocrlf", "true"]);
        fs::write(root.join(".gitattributes"), b"*.txt text eol=lf ident\n").unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(
            root.join("nested/.gitattributes"),
            b"/first.txt -text -ident\n",
        )
        .unwrap();
        let file = root.join("nested/first.txt");
        let bytes = b"first\r\n$Id: something $\r\n";
        fs::write(&file, bytes).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();

        let read = RepositoryRead::open(&root).unwrap().unwrap();
        let first = capture(&read, b"nested/first.txt", None).unwrap().unwrap();
        assert_eq!(first.bytes, bytes);
        assert_eq!(first.mode, Mode::FILE_EXECUTABLE);

        fs::write(
            root.join(".git/info/attributes"),
            b"nested/first.txt text eol=lf ident\n",
        )
        .unwrap();
        let read = RepositoryRead::open(&root).unwrap().unwrap();
        let second = capture(&read, b"nested/first.txt", None).unwrap().unwrap();
        assert_eq!(second.bytes, b"first\n$Id$\n");
        assert_ne!(first.observation, second.observation);
        git(&root, &["add", "--", "nested/first.txt"]);
        let object = git(&root, &["rev-parse", ":nested/first.txt"]);
        let native = read
            .repo
            .find_blob(gix::ObjectId::from_hex(object.as_bytes()).unwrap())
            .unwrap();
        assert_eq!(native.data, second.bytes);
        assert_eq!(fs::read(file).unwrap(), bytes);
    }

    #[test]
    fn refuses_external_clean_and_aliases_and_recognizes_removed_parents() {
        let (_fixture, root) = fixture();
        git(&root, &["init", "-q"]);
        git(
            &root,
            &[
                "config",
                "filter.custom.clean",
                "touch should-never-run; cat",
            ],
        );
        fs::write(root.join(".gitattributes"), b"*.txt filter=custom\n").unwrap();
        fs::write(root.join("plain.txt"), b"bytes\n").unwrap();
        symlink("plain.txt", root.join("alias.txt")).unwrap();
        let read = RepositoryRead::open(&root).unwrap().unwrap();
        assert!(capture(&read, b"plain.txt", None).is_err());
        assert!(capture(&read, b"alias.txt", None).is_err());
        assert!(!root.join("should-never-run").exists());
        assert!(
            capture(&read, b"removed/sub/file.txt", None)
                .unwrap()
                .is_none()
        );
    }

    /// `git lfs install` puts the driver in the user's global config, which
    /// Cate does not read. Git stores the whole file when it knows no driver,
    /// so the attribute alone has to stop Stage.
    #[test]
    fn stage_refuses_a_filtered_file_whose_driver_is_not_in_the_repository() {
        const LFS: &str = "*.bin filter=lfs diff=lfs merge=lfs -text\n";
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let authority = cate_protocol::trust_rpc::TrustCursor {
            epoch: cate_model::EpochId::new("lfs-attribute").unwrap(),
            revision: 1,
        };
        let stage = |root: &Path, path: &str| {
            crate::repository::index_edits::prepare(
                root,
                root.parent().unwrap(),
                &authority,
                &None,
                cate_protocol::repository_rpc::IndexEditRequest {
                    checkout: None,
                    path: cate_protocol::file_rpc::FilePath::Utf8(path.into()),
                    previous_path: None,
                    edit: cate_protocol::repository_rpc::IndexEdit::Stage,
                },
                &cancelled,
            )
        };
        for (place, attributes) in [
            (".gitattributes", LFS),
            (".git/info/attributes", LFS),
            ("assets/.gitattributes", "large.bin filter=lfs\n"),
            (
                ".gitattributes",
                "[attr]stored filter=lfs -text\n*.bin stored\n",
            ),
            // Only the index still has the attributes.
            ("staged", LFS),
        ] {
            let (_fixture, root) = fixture();
            git(&root, &["init", "-q"]);
            fs::create_dir(root.join("assets")).unwrap();
            fs::write(root.join("assets/large.bin"), b"\0whole file\r\n").unwrap();
            // Without the attribute the same file can be staged.
            assert!(stage(&root, "assets/large.bin").is_ok());
            if place == "staged" {
                fs::write(root.join(".gitattributes"), attributes).unwrap();
                git(&root, &["add", "--", ".gitattributes"]);
                fs::remove_file(root.join(".gitattributes")).unwrap();
            } else {
                fs::write(root.join(place), attributes).unwrap();
            }
            assert!(
                stage(&root, "assets/large.bin").is_err(),
                "{place}: {attributes}"
            );
            // Native Git without the driver stores the whole file.
            git(&root, &["add", "--", "assets/large.bin"]);
            assert_eq!(
                git(&root, &["cat-file", "-s", ":assets/large.bin"]),
                "13",
                "{place}"
            );
        }
    }
}
