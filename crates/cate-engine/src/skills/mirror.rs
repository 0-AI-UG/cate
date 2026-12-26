//! Keeps Cate's copies of skills current: the workspace's skills in every
//! worktree checkout, so an agent finds them in its own folder, and Cate's own
//! `cate-cli` in the workspace. What Cate wrote is recorded beside them; a copy
//! a person edited or put there is never overwritten or removed.

use super::bundle::{Checkout, Files, content_hash, rolled_back};
use cate_model::skills::valid_folder;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

const RECORD: &str = ".cate/skills-mirror.json";
const MAX_RECORD_BYTES: usize = 1024 * 1024;

/// The skills a checkout should hold; `None` for one whose files are missing
/// at their source, so a copy of it is left alone.
pub(super) type Desired = BTreeMap<String, Option<Files>>;

/// Each skill Cate wrote, by name, with the hash of its files.
type Owned = BTreeMap<String, String>;

/// Missing or broken, the record gives Cate no ownership.
fn read_record(checkout: &Checkout<'_>) -> io::Result<(Option<Vec<u8>>, Owned)> {
    let record = Path::new(RECORD);
    let bytes = match checkout.writer.read_unaliased(record, MAX_RECORD_BYTES) {
        Ok(bytes) => bytes,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(cause) => return Err(cause),
    };
    let mut owned = Owned::new();
    if let Ok(record) = serde_json::from_slice::<Value>(&bytes)
        && let Some(Value::Object(skills)) = record.get("skills")
    {
        for (name, hash) in skills {
            if let Some(hash) = hash.as_str().filter(|_| valid_folder(name)) {
                owned.insert(name.clone(), hash.to_owned());
            }
        }
    }
    Ok((Some(bytes), owned))
}

fn write_record(
    checkout: &Checkout<'_>,
    previous: Option<&[u8]>,
    skills: &Owned,
) -> io::Result<()> {
    #[derive(Serialize)]
    struct Record<'a> {
        skills: &'a Owned,
    }
    let mut bytes = serde_json::to_vec_pretty(&Record { skills })?;
    bytes.push(b'\n');
    checkout
        .writer
        .replace_if_matches(Path::new(RECORD), previous, &bytes)
}

/// Brings `checkout` to `desired`; `only` names the one skill to look at. The
/// files and the record change together.
pub(super) fn sync(
    checkout: &Checkout<'_>,
    root: &Path,
    desired: &Desired,
    only: Option<&str>,
) -> io::Result<()> {
    let (previous, before) = read_record(checkout)?;
    let mut owned = before.clone();
    let names: BTreeSet<&str> = match only {
        Some(name) => [name].into(),
        None => before
            .keys()
            .chain(desired.keys())
            .map(String::as_str)
            .collect(),
    };
    let mut changes = Vec::new();
    let result = (|| {
        for name in names {
            let files = match desired.get(name) {
                Some(None) => continue,
                Some(Some(files)) => Some(files),
                None => None,
            };
            let current = checkout.read(name)?;
            let hash = current.as_ref().map(content_hash);
            let ours = hash.is_some() && hash.as_ref() == owned.get(name);
            if current.is_some() && !ours {
                owned.remove(name);
                continue;
            }
            let Some(files) = files else {
                if current.is_some() {
                    changes.push(checkout.hide(name)?);
                }
                owned.remove(name);
                continue;
            };
            let next = content_hash(files);
            if hash.as_ref() != Some(&next) {
                if current.is_none() {
                    checkout.writer.ensure_directories(Path::new(".cate"))?;
                    crate::repository::worktrees::start::ignore_cate_folder(root, checkout.writer)?;
                }
                changes.push(checkout.write(name, current, files, false)?);
            }
            owned.insert(name.to_owned(), next);
        }
        if owned != before {
            write_record(checkout, previous.as_deref(), &owned)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            for change in changes {
                checkout.keep(change);
            }
            Ok(())
        }
        Err(cause) => Err(rolled_back(checkout, changes, cause)),
    }
}
