use serde::{Deserialize, Serialize};

pub const MAX_SKILL_SOURCES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSourceSpec {
    pub repo: String,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl SkillSourceSpec {
    pub fn normalized(mut self) -> Option<Self> {
        self.repo = github_repository(&self.repo)?;
        self.reference = self.reference.filter(|value| !value.is_empty());
        self.path = self.path.filter(|value| !value.is_empty());
        if self
            .reference
            .as_deref()
            .is_some_and(|value| !valid_ref(value))
            || self
                .path
                .as_deref()
                .is_some_and(|value| !valid_subdirectory(value))
        {
            return None;
        }
        Some(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSource {
    pub id: String,
    pub repo: String,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl SkillSource {
    pub fn spec(&self) -> SkillSourceSpec {
        SkillSourceSpec {
            repo: self.repo.clone(),
            reference: self.reference.clone(),
            path: self.path.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSources {
    pub sources: Vec<SkillSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveSkillSource {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefreshSkillSource {
    pub id: String,
}

pub fn valid_source_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn github_repository(input: &str) -> Option<String> {
    if input.len() > 512 {
        return None;
    }
    let input = input.trim().to_ascii_lowercase();
    let host_path = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"));
    let path = if let Some(url) = host_path {
        url.strip_prefix("github.com/")
            .or_else(|| url.strip_prefix("www.github.com/"))?
    } else {
        input
            .strip_prefix("github.com/")
            .or_else(|| input.strip_prefix("www.github.com/"))
            .unwrap_or(&input)
    };
    let (owner, name) = path.trim_end_matches('/').split_once('/')?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    if !(1..=39).contains(&owner.len())
        || owner.starts_with('-')
        || owner.ends_with('-')
        || !owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || !(1..=100).contains(&name.len())
        || name == "."
        || name == ".."
        || name.ends_with(".git")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

fn valid_ref(value: &str) -> bool {
    value.len() <= 255
        && value != "@"
        && !value.starts_with('-')
        && !value.ends_with('.')
        && !value.contains("..")
        && !value.contains("@{")
        && !value
            .chars()
            .any(|ch| ch.is_control() || " ~^:?*[\\".contains(ch))
        && value
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

fn valid_subdirectory(value: &str) -> bool {
    value.len() <= 1024
        && !value.contains('\\')
        && !value.chars().any(char::is_control)
        && value
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
