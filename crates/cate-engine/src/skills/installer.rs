//! Puts skills into `.cate/skills` and lists them in `.cate/skills.json`. That
//! file is shared through Git: it says where each skill came from, so another
//! machine can install the same ones.

use super::bundle::{Checkout, Files, rolled_back};
use cate_model::skills::{
    SKILL_ENTRY, SkillSourceRef, SkillToInstall, slug, text_order, with_name,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path};

const MANIFEST: &str = ".cate/skills.json";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

/// A skill a person installed. No paths: the file is shared.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Listed {
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    pub(super) id: String,
    pub(super) source: SkillSourceRef,
}

impl Listed {
    pub(super) fn to_install(&self) -> SkillToInstall {
        SkillToInstall {
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            source: self.source.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Manifest {
    /// The file as it was read.
    bytes: Option<Vec<u8>>,
    broken: bool,
    pub(super) skills: BTreeMap<String, Listed>,
}

impl Manifest {
    /// A row another machine wrote is checked like any input; one of another
    /// shape, as an older Cate's, is not one of ours.
    pub(super) fn read(checkout: &Checkout<'_>) -> io::Result<Self> {
        let path = Path::new(MANIFEST);
        let bytes = match checkout.writer.read_unaliased(path, MAX_MANIFEST_BYTES) {
            Ok(bytes) => bytes,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(cause) => return Err(cause),
        };
        let parsed = serde_json::from_slice::<Value>(&bytes);
        let mut skills = BTreeMap::new();
        if let Ok(Value::Object(file)) = &parsed
            && let Some(Value::Array(rows)) = file.get("skills")
        {
            for row in rows {
                if let Ok(row) = serde_json::from_value::<Listed>(row.clone())
                    && slug(&row.name) == row.name
                    && row.to_install().valid()
                {
                    skills.insert(row.name.clone(), row);
                }
            }
        }
        Ok(Self {
            broken: parsed.is_err() && !bytes.is_empty(),
            bytes: Some(bytes),
            skills,
        })
    }

    /// Writes the list in place of what was read, and of nothing else.
    fn write(&self, checkout: &Checkout<'_>) -> io::Result<()> {
        if self.broken {
            // Most often a merge conflict a person has yet to settle.
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{MANIFEST} is not valid JSON. Repair or delete it first."),
            ));
        }
        #[derive(Serialize)]
        struct File<'a> {
            skills: Vec<&'a Listed>,
        }
        let mut skills: Vec<_> = self.skills.values().collect();
        skills.sort_by(|a, b| text_order(&a.name, &b.name));
        let mut bytes = serde_json::to_vec_pretty(&File { skills })?;
        bytes.push(b'\n');
        checkout
            .writer
            .replace_if_matches(Path::new(MANIFEST), self.bytes.as_deref(), &bytes)
    }
}

/// Refuses a name that another skill of the workspace has.
pub(super) fn check_free(
    checkout: &Checkout<'_>,
    manifest: &Manifest,
    skill: &SkillToInstall,
) -> io::Result<()> {
    let name = skill.folder();
    let taken = match manifest.skills.get(&name) {
        Some(row) => row.id != skill.id,
        None => checkout
            .writer
            .has_unaliased_directory(&super::bundle::folder(&name))?,
    };
    if taken {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("Another skill named {name} is already in this workspace"),
        ));
    }
    Ok(())
}

/// Puts a skill's files in its folder and its row in the list. Files a person
/// added to the folder stay.
pub(super) fn install(
    checkout: &Checkout<'_>,
    skill: &SkillToInstall,
    mut files: Files,
) -> io::Result<()> {
    let name = skill.folder();
    let Some(entry) = files.get_mut(SKILL_ENTRY) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The skill has no SKILL.md",
        ));
    };
    if let Ok(text) = std::str::from_utf8(entry) {
        *entry = with_name(text, &name).into_bytes();
    }
    let mut manifest = Manifest::read(checkout)?;
    check_free(checkout, &manifest, skill)?;
    let current = checkout.read(&name)?;
    let change = checkout.write(&name, current, &files, true)?;
    manifest.skills.insert(
        name.clone(),
        Listed {
            name,
            description: skill.description.clone(),
            id: skill.id.clone(),
            source: skill.source.clone(),
        },
    );
    match manifest.write(checkout) {
        Ok(()) => {
            checkout.keep(change);
            Ok(())
        }
        Err(cause) => Err(rolled_back(checkout, vec![change], cause)),
    }
}

/// Removes a skill's folder, whatever is in it, and its row.
pub(super) fn uninstall(checkout: &Checkout<'_>, name: &str) -> io::Result<()> {
    let mut manifest = Manifest::read(checkout)?;
    let there = checkout
        .writer
        .has_unaliased_directory(&super::bundle::folder(name))?;
    let change = there.then(|| checkout.hide(name)).transpose()?;
    if manifest.skills.remove(name).is_some()
        && let Err(cause) = manifest.write(checkout)
    {
        return Err(rolled_back(checkout, Vec::from_iter(change), cause));
    }
    if let Some(change) = change {
        checkout.keep(change);
    }
    Ok(())
}
