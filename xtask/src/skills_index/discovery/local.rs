use super::{
    Candidates, MAX_SKILL_BYTES, MAX_TREE_BYTES, Result, discovered_candidate, frontmatter,
    valid_oid,
};
use cate_foundation::{ConfinedDirectory, DirectoryEntryKind};
use cate_protocol::skill_rpc::SkillSourceSpec;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MAX_ENTRIES: usize = 16_384;
const MAX_RELATIVE_PATH_BYTES: usize = 1024;
const PAGE_ENTRIES: usize = 128;
const PAGE_NAME_BYTES: usize = 64 * 1024;

pub(super) fn collect(
    checkout: &Path,
    sources: &BTreeMap<String, (SkillSourceSpec, bool)>,
    candidates: &mut Candidates,
) -> Result {
    let root = fs::canonicalize(checkout)?;
    let checkout = ConfinedDirectory::open(&root)?;
    let mut remaining_entries = MAX_ENTRIES;
    let mut observations = Vec::new();
    let relative_root = Path::new(".");
    for (source_id, (source, _)) in sources.iter().filter(|(_, (_, first_party))| *first_party) {
        if let Some(revision) = source
            .reference
            .as_deref()
            .filter(|revision| valid_oid(revision))
        {
            collect_commit(
                &root,
                source_id,
                source,
                revision,
                candidates,
                &mut remaining_entries,
            )?;
            continue;
        }
        let start = source.path.as_deref().map_or(relative_root, Path::new);
        let mut pending = vec![start.to_owned()];
        while let Some(directory) = pending.pop() {
            let mut listing = checkout.list_unaliased(&directory)?;
            observations.push(listing.observation());
            loop {
                let page = listing.next_page(PAGE_ENTRIES, PAGE_NAME_BYTES)?;
                remaining_entries = remaining_entries
                    .checked_sub(page.entries.len())
                    .ok_or("too many entries in first-party Skills directories")?;
                for entry in page.entries {
                    let child = if directory == relative_root {
                        PathBuf::from(&entry.name)
                    } else {
                        directory.join(&entry.name)
                    };
                    match entry.kind {
                        kind if entry.name == "SKILL.md" && kind != DirectoryEntryKind::File => {
                            return Err("first-party SKILL.md must be a regular file".into());
                        }
                        DirectoryEntryKind::Directory if entry.name != ".git" => {
                            if child.as_os_str().len() > MAX_RELATIVE_PATH_BYTES {
                                return Err(
                                    "first-party Skills directory path exceeds 1024 bytes".into()
                                );
                            }
                            pending.push(child);
                        }
                        DirectoryEntryKind::File if entry.name == "SKILL.md" => {
                            let path = if directory == relative_root {
                                None
                            } else {
                                Some(
                                    directory
                                        .to_str()
                                        .ok_or("invalid UTF-8 in first-party Skills path")?
                                        .to_owned(),
                                )
                            };
                            let bytes = checkout.read_unaliased(&child, MAX_SKILL_BYTES)?;
                            push_skill(candidates, source_id, source, path, &bytes)?;
                        }
                        _ => {}
                    }
                }
                if page.complete {
                    break;
                }
            }
        }
    }
    for observation in observations {
        if !observation.unchanged()? {
            return Err("first-party Skills directories changed during discovery".into());
        }
    }
    Ok(())
}

fn collect_commit(
    checkout: &Path,
    source_id: &str,
    source: &SkillSourceSpec,
    revision: &str,
    candidates: &mut Candidates,
    remaining_entries: &mut usize,
) -> Result {
    if git(
        checkout,
        &["rev-parse", "--show-prefix"],
        MAX_RELATIVE_PATH_BYTES,
    )? != b"\n"
    {
        return Err("pinned first-party Skills input must be a Git checkout root".into());
    }
    if git(checkout, &["cat-file", "-t", revision], 16)? != b"commit\n" {
        return Err("pinned first-party Skills revision must name a commit".into());
    }
    let mut args = vec!["ls-tree", "-rtz", "--full-tree", revision, "--"];
    args.extend(source.path.as_deref());
    let entries = git(checkout, &args, MAX_TREE_BYTES)?;
    let mut scope_found = source.path.is_none();
    for entry in entries
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        *remaining_entries = remaining_entries
            .checked_sub(1)
            .ok_or("too many entries in first-party Skills directories")?;
        let tab = entry
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or("invalid Git tree entry")?;
        let path = &entry[tab + 1..];
        let metadata = std::str::from_utf8(&entry[..tab])?;
        if source
            .path
            .as_ref()
            .is_some_and(|scope| path == scope.as_bytes())
        {
            scope_found = metadata.starts_with("040000 tree ");
        }
        if path != b"SKILL.md" && !path.ends_with(b"/SKILL.md") {
            continue;
        }
        let oid = metadata
            .strip_prefix("100644 blob ")
            .or_else(|| metadata.strip_prefix("100755 blob "))
            .filter(|oid| valid_oid(oid))
            .ok_or("first-party SKILL.md must be a regular file")?;
        let path = std::str::from_utf8(path)?;
        let directory = path.rsplit_once('/').map(|(directory, _)| directory);
        if directory.is_some_and(|directory| directory.len() > MAX_RELATIVE_PATH_BYTES) {
            return Err("first-party Skills directory path exceeds 1024 bytes".into());
        }
        let bytes = git(checkout, &["cat-file", "blob", oid], MAX_SKILL_BYTES)?;
        push_skill(
            candidates,
            source_id,
            source,
            directory.map(str::to_owned),
            &bytes,
        )?;
    }
    if !scope_found {
        return Err(
            "declared first-party Skills directory is missing from the pinned commit".into(),
        );
    }
    Ok(())
}

fn push_skill(
    candidates: &mut Candidates,
    source_id: &str,
    source: &SkillSourceSpec,
    path: Option<String>,
    bytes: &[u8],
) -> Result {
    let spec = SkillSourceSpec {
        repo: source.repo.clone(),
        reference: Some(source.reference.as_deref().unwrap_or("main").to_owned()),
        path,
    }
    .normalized()
    .ok_or("invalid first-party Skills reference")?;
    let contents = std::str::from_utf8(bytes)?;
    let fields = frontmatter(contents).ok_or("unclosed first-party Skills frontmatter")?;
    candidates.push(discovered_candidate(source_id, spec, fields, None))
}

fn git(checkout: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>> {
    let mut child = Command::new("git")
        .current_dir(checkout)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "--no-optional-locks",
            "--no-replace-objects",
            "--literal-pathspecs",
        ])
        .args(args)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped Git output")
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > limit {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if bytes.len() > limit {
        return Err("pinned first-party Git output exceeds its size limit".into());
    }
    if !status.success() {
        return Err(format!("first-party Git {} failed ({status})", args[0]).into());
    }
    Ok(bytes)
}
