use super::{SkillSourceSpec, bounded_text, valid_catalog_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_CURATED_SEED_BYTES: usize = 2 * 1024 * 1024;
const MAX_CURATED_ENTRIES: usize = 4096;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CuratedSkillSeed {
    pub generated_at: String,
    pub skills: Vec<CuratedSkillSeedEntry>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CuratedSkillSeedEntry {
    pub id: String,
    pub name: String,
    /// Searched by the catalog; not part of a catalog entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub source: SkillSourceSpec,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stars: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl CuratedSkillSeed {
    /// Decode a curated catalog and normalize repository identities.
    /// Additional publisher metadata may appear alongside the projected fields.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_CURATED_SEED_BYTES {
            return None;
        }
        let mut seed: Self = serde_json::from_slice(bytes).ok()?;
        if seed.skills.is_empty()
            || seed.skills.len() > MAX_CURATED_ENTRIES
            || !valid_timestamp(&seed.generated_at)
        {
            return None;
        }
        let mut ids = BTreeSet::new();
        let mut references = BTreeSet::new();
        for skill in &mut seed.skills {
            skill.source = skill.source.clone().normalized()?;
            if !valid_catalog_id(&skill.id)
                || skill.id.starts_with("registered-")
                || !ids.insert(skill.id.as_str())
                || !references.insert((skill.source.repo.as_str(), skill.source.path.as_deref()))
                || skill.name.trim().is_empty()
                || !bounded_text(&skill.name, 256)
                || skill
                    .description
                    .as_ref()
                    .is_some_and(|description| !bounded_text(description, 4096))
                || skill
                    .updated_at
                    .as_ref()
                    .is_some_and(|date| !bounded_text(date, 64))
            {
                return None;
            }
        }
        Some(seed)
    }
}

fn valid_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 24
        || !bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            10 => *byte == b'T',
            13 | 16 => *byte == b':',
            19 => *byte == b'.',
            23 => *byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    let number = |start: usize, end: usize| {
        bytes[start..end]
            .iter()
            .fold(0u32, |value, digit| value * 10 + u32::from(digit - b'0'))
    };
    let year = number(0, 4);
    let days = match number(5, 7) {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&number(8, 10))
        && number(11, 13) < 24
        && number(14, 16) < 60
        && number(17, 19) < 60
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_seed_decodes_checked_in_asset_with_normalized_sources() {
        let bytes = include_bytes!("../../../../assets/registry/skills-index.json");
        let seed = CuratedSkillSeed::decode(bytes).unwrap();
        assert!(
            seed.skills
                .iter()
                .any(|skill| skill.id == "cate/cate-cli" && skill.source.repo == "0-ai-ug/cate")
        );
    }
}
