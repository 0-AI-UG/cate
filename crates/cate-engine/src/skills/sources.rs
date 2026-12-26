//! The repositories a workspace added to the catalog, and those of Cate's it
//! took out (`<data>/skills/sources.json`).

use cate_foundation::{JsonStore, fill_random, prepare_private_directory};
use cate_model::skills::SkillRepo;
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

const MAX_BYTES: usize = 256 * 1024;
const MAX_SOURCES: usize = 64;

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Source {
    /// The start of its skills' catalog IDs.
    pub(super) id: String,
    #[serde(flatten)]
    pub(super) repo: SkillRepo,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Sources {
    #[serde(default)]
    pub(super) sources: Vec<Source>,
    /// What is removed is kept, not what is left, so repositories Cate adds
    /// later show up.
    #[serde(default)]
    pub(super) removed: Vec<String>,
}

fn store(data: &Path) -> io::Result<JsonStore<Sources>> {
    let folder = data.join("skills");
    prepare_private_directory(&folder)?;
    JsonStore::new(
        &folder.join("sources.json"),
        MAX_BYTES,
        |state: &Sources| {
            state
                .sources
                .iter()
                .all(|source| !source.id.is_empty() && source.id.len() <= 64 && source.repo.valid())
        },
    )
    .map_err(io::Error::other)
}

pub(super) fn read(data: &Path) -> io::Result<Sources> {
    if !data.join("skills/sources.json").exists() {
        return Ok(Sources::default());
    }
    let state = store(data)?.load_strict().map_err(io::Error::other)?;
    Ok(state.unwrap_or_default())
}

fn change(data: &Path, change: impl FnOnce(&mut Sources) -> io::Result<()>) -> io::Result<()> {
    let mut store = store(data)?;
    let state = store.load_strict().map_err(io::Error::other)?;
    let mut state = state.unwrap_or_default();
    change(&mut state)?;
    store.save(&state).map_err(io::Error::other)
}

impl Sources {
    pub(super) fn leaves_out(&self, repo: &str) -> bool {
        let mut removed = self.removed.iter();
        removed.any(|removed| removed.eq_ignore_ascii_case(repo))
    }
}

/// A repository of Cate's that was removed is only put back.
pub(super) fn add(data: &Path, repo: SkillRepo) -> io::Result<()> {
    change(data, |state| {
        if state.leaves_out(&repo.repo) {
            let other = |removed: &String| !removed.eq_ignore_ascii_case(&repo.repo);
            state.removed.retain(other);
            return Ok(());
        }
        let known = state.sources.iter().any(|source| {
            source.repo.repo.eq_ignore_ascii_case(&repo.repo) && source.repo.path == repo.path
        });
        if known {
            return Ok(());
        }
        if state.sources.len() >= MAX_SOURCES {
            return Err(io::Error::other(format!(
                "A workspace can add {MAX_SOURCES} repositories at most."
            )));
        }
        let mut id = [0; 16];
        fill_random(&mut id)?;
        state.sources.push(Source {
            id: format!("{:032x}", u128::from_le_bytes(id)),
            repo,
        });
        Ok(())
    })
}

/// Drops what the workspace added of `repo`; one of `cates` is left out too.
pub(super) fn remove(data: &Path, repo: &str, cates: bool) -> io::Result<()> {
    change(data, |state| {
        let other = |source: &Source| !source.repo.repo.eq_ignore_ascii_case(repo);
        state.sources.retain(other);
        if cates && !state.leaves_out(repo) {
            state.removed.push(repo.to_owned());
        }
        Ok(())
    })
}

pub(super) fn restore(data: &Path) -> io::Result<()> {
    change(data, |state| {
        state.removed.clear();
        Ok(())
    })
}
