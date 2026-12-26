//! Skills: folders with a `SKILL.md` (`name` and `description` frontmatter,
//! plus optional scripts, references and assets) that Cate keeps once per
//! workspace, in `.cate/skills/<name>/`.

pub mod catalog;
mod frontmatter;
pub use catalog::{
    SkillFilter, SkillOrder, by_repo, search, search_terms, skill_to_reinstall, source_url,
};
pub use frontmatter::{Frontmatter, with_name};

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Cate's own skill about the `cate` command: every agent gets it, so it is
/// never listed, placed or installed by a person.
pub const CATE_CLI_SKILL: &str = "cate-cli";
/// The folder of a workspace that holds its skills.
pub const SKILL_FOLDER: &str = ".cate/skills";
pub const SKILL_ENTRY: &str = "SKILL.md";

const MAX_NAME: usize = 64;
const MAX_TEXT: usize = 256;
const MAX_DESCRIPTION: usize = 4096;
const MAX_SOURCE_PATH: usize = 1024;

/// Where a skill lives: the folder of a repository that holds its SKILL.md.
/// An empty path is the repository's root.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SkillSourceRef {
    /// `owner/name`.
    pub repo: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub path: String,
}

impl SkillSourceRef {
    pub fn valid(&self) -> bool {
        valid_repo(&self.repo)
            && (self.reference.is_empty() || valid_reference(&self.reference))
            && (self.path.is_empty() || valid_path(&self.path))
    }

    /// Equal for two spellings of the same folder.
    pub fn key(&self) -> (String, &str) {
        (self.repo.to_ascii_lowercase(), &self.path)
    }
}

/// What installing needs of a catalog entry, or of a skill known already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillToInstall {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: SkillSourceRef,
}

impl SkillToInstall {
    pub fn valid(&self) -> bool {
        let text = |text: &str, limit| !text.is_empty() && text.chars().count() <= limit;
        text(&self.id, 2 * MAX_TEXT)
            && text(&self.name, MAX_TEXT)
            && self.description.chars().count() <= MAX_DESCRIPTION
            && self.source.valid()
    }

    /// The folder it is installed into, and what a canvas names it by.
    pub fn folder(&self) -> String {
        slug(&self.name)
    }
}

/// One catalog entry: a skill of the curated index, of a repository the
/// workspace added, or one the runtime carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillEntry {
    #[serde(flatten)]
    pub skill: SkillToInstall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// Cate's own skills come first in the catalog.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_party: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "error", rename_all = "camelCase")]
pub enum SkillState {
    Installed,
    Installing,
    /// Why.
    Failed(String),
    /// Listed, but its files are not there.
    Missing,
}

/// A skill of the workspace: in `.cate/skills`, listed in the manifest
/// `.cate/skills.json`, or on its way there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSkill {
    /// Its folder.
    pub name: String,
    /// The name its SKILL.md gives, else the folder's.
    pub title: String,
    pub description: String,
    pub state: SkillState,
    /// SKILL.md on the runtime's machine.
    pub path: String,
    /// Its catalog ID and where it came from; absent for a folder a person
    /// put there.
    pub origin: Option<SkillOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillOrigin {
    pub id: String,
    pub source: SkillSourceRef,
}

impl WorkspaceSkill {
    /// What installing it again takes, where its source is known.
    pub fn to_install(&self) -> Option<SkillToInstall> {
        let origin = self.origin.as_ref()?;
        Some(SkillToInstall {
            id: origin.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            source: origin.source.clone(),
        })
    }
}

/// Skills are read and installed in a trusted workspace only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSkills {
    pub trusted: bool,
    pub skills: Vec<WorkspaceSkill>,
}

impl WorkspaceSkills {
    pub fn get(&self, name: &str) -> Option<&WorkspaceSkill> {
        self.skills.iter().find(|skill| skill.name == name)
    }
}

/// A repository, or a folder in one, that a person names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRepo {
    /// `owner/name`.
    pub repo: String,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl SkillRepo {
    /// `owner/name`, its GitHub address, or the address of a folder in it.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.split(['?', '#']).next().unwrap_or_default();
        let mut rest = text;
        for prefix in ["https://", "http://"] {
            rest = rest.strip_prefix(prefix).unwrap_or(rest);
        }
        let schemed = rest.len() != text.len();
        let host = rest.strip_prefix("www.").unwrap_or(rest);
        let rest = match host.strip_prefix("github.com/") {
            Some(rest) => rest,
            None if schemed => return None,
            None => rest,
        };
        let mut parts = rest.strip_suffix('/').unwrap_or(rest).splitn(5, '/');
        let (owner, name) = (parts.next()?, parts.next()?);
        let name = name.strip_suffix(".git").unwrap_or(name);
        let (reference, path) = match parts.next() {
            None => (None, None),
            Some("tree" | "blob") => (Some(parts.next()?.to_owned()), parts.next()),
            Some(_) => return None,
        };
        let path = path.map(|path| {
            let folder = path.strip_suffix(SKILL_ENTRY).unwrap_or(path);
            match folder.strip_suffix('/') {
                Some(folder) => folder.to_owned(),
                None if folder.is_empty() => String::new(),
                None => path.to_owned(),
            }
        });
        let repo = Self {
            repo: format!("{owner}/{name}"),
            reference,
            path: path.filter(|path| !path.is_empty()),
        };
        repo.valid().then_some(repo)
    }

    pub fn valid(&self) -> bool {
        valid_repo(&self.repo)
            && self.reference.as_deref().is_none_or(valid_reference)
            && self.path.as_deref().is_none_or(valid_path)
    }
}

/// A repository the workspace added, and why it could not be read, if so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSource {
    pub repo: SkillRepo,
    pub error: Option<String>,
}

/// What the workspace changed about the catalog's repositories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSources {
    pub added: Vec<SkillSource>,
    /// Those of Cate's that it took out, as `owner/name`.
    pub removed: Vec<String>,
}

/// What a repository holds, looked up before it is added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRepoPreview {
    pub repo: String,
    pub stars: Option<u64>,
    pub skills: Vec<SkillPreview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillPreview {
    pub name: String,
    pub description: String,
    /// The catalog lists it already.
    pub in_catalog: bool,
}

/// A skill as a prompt refers to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillReference {
    pub description: String,
    /// SKILL.md relative to the agent's folder, absolute when it is not in
    /// there, or nothing when the skill's files are missing.
    pub path: Option<String>,
}

/// Lowercase and hyphenated, as the standard names skills. It is both the
/// folder's name and the one in the frontmatter.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(MAX_NAME);
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() { "skill" } else { slug }.into()
}

/// Whether `name` can be a skill's folder: one plain, visible path segment.
pub fn valid_folder(name: &str) -> bool {
    !name.starts_with('.') && name.len() <= 255 && valid_path(name) && !name.contains('/')
}

/// A path that stays below the folder it is relative to.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_SOURCE_PATH
        && !path.contains(|c: char| c == '\\' || c.is_control())
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

fn valid_repo(repo: &str) -> bool {
    let part = |part: &str, extra: &[char]| {
        !part.is_empty()
            && part.len() <= 100
            && !matches!(part, "." | "..")
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
    };
    repo.split_once('/')
        .is_some_and(|(owner, name)| part(owner, &['-', '_']) && part(name, &['-', '_', '.']))
}

fn valid_reference(reference: &str) -> bool {
    valid_path(reference)
        && reference.len() <= 255
        && !reference.contains([' ', '~', '^', ':', '?', '*', '['])
}

/// Text as a person sorts it: punctuation, then digits, then letters of
/// either case together. It is what `localeCompare` does with plain names,
/// which the record of copied skills also depends on.
pub fn text_order(a: &str, b: &str) -> Ordering {
    const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    fn weight(c: char) -> (u8, u32) {
        match PUNCTUATION.find(c) {
            _ if c.is_whitespace() => (0, 0),
            Some(at) => (1, at as u32),
            None if c.is_ascii_digit() => (2, c as u32),
            None => (3, c.to_lowercase().next().unwrap_or(c) as u32),
        }
    }
    let lower_first = |text: &str| text.chars().map(char::is_uppercase).collect::<Vec<_>>();
    a.chars()
        .map(weight)
        .cmp(b.chars().map(weight))
        .then_with(|| lower_first(a).cmp(&lower_first(b)))
        .then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_becomes_one_plain_folder() {
        for (name, folder) in [
            ("PDF Tools", "pdf-tools"),
            ("  --Weird__name!! ", "weird-name"),
            ("../../etc/passwd", "etc-passwd"),
            ("日本", "skill"),
            ("", "skill"),
        ] {
            assert_eq!(slug(name), folder, "{name}");
        }
        let long = slug(&format!("{} b", "a".repeat(63)));
        assert_eq!(long, "a".repeat(63), "no hyphen is left at the end");
        for name in ["", ".", "..", ".hidden", "a/b", "a\\b", "a\nb"] {
            assert!(!valid_folder(name), "{name:?}");
        }
        assert!(valid_folder("My Skill"));
    }

    #[test]
    fn a_repository_is_read_from_a_name_an_address_or_a_folder() {
        let parsed = |text: &str| {
            let SkillRepo {
                repo,
                reference,
                path,
            } = SkillRepo::parse(text)?;
            let or_none = |text: Option<String>| text.unwrap_or_default();
            Some([repo, or_none(reference), or_none(path)].join("|"))
        };
        for (text, expected) in [
            ("Owner/Repo", "Owner/Repo||"),
            (" https://github.com/o/r.git ", "o/r||"),
            ("http://www.github.com/o/r/?tab=readme#x", "o/r||"),
            ("github.com/o/r.js", "o/r.js||"),
            ("https://github.com/o/r/tree/main", "o/r|main|"),
            ("https://github.com/o/r/tree/main/a/b/", "o/r|main|a/b"),
            ("https://github.com/o/r/blob/v1/a/SKILL.md", "o/r|v1|a"),
            ("https://github.com/o/r/blob/v1/SKILL.md", "o/r|v1|"),
        ] {
            assert_eq!(parsed(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "",
            "owner",
            "https://gitlab.com/o/r",
            "https://github.com/o",
            "https://github.com/o/r/issues",
            "https://github.com/o/r/tree/main/../../x",
            "o/..",
            "o r/x",
            "git@github.com:o/r.git",
        ] {
            assert_eq!(parsed(text), None, "{text}");
        }
    }

    #[test]
    fn names_order_as_in_a_list_for_people() {
        let mut names = vec![
            "SKILL.md",
            "scripts/run.py",
            "Zeta",
            "agents.md",
            "_x",
            "10",
            "a-b",
            "ab",
            "a b",
            "Ab",
        ];
        names.sort_by(|a, b| text_order(a, b));
        assert_eq!(
            names,
            [
                "_x",
                "10",
                "a b",
                "a-b",
                "ab",
                "Ab",
                "agents.md",
                "scripts/run.py",
                "SKILL.md",
                "Zeta"
            ]
        );
    }
}
