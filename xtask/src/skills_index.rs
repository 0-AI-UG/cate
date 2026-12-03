use crate::Result;
use cate_protocol::skill_rpc::{
    CuratedSkillSeed, CuratedSkillSeedEntry, SkillSourceSpec, valid_catalog_id,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

#[cfg(unix)]
mod discovery;

const MIN_EXTERNAL_STARS: u32 = 10_000;
const MAX_INPUT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Declarations {
    version: u32,
    sources: Vec<Declaration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Declaration {
    id: String,
    #[serde(flatten)]
    source: SkillSourceSpec,
    #[serde(default)]
    first_party: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    generated_at: String,
    skills: Vec<Candidate>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    #[serde(flatten)]
    entry: CuratedSkillSeedEntry,
    #[serde(default)]
    description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provenance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_party: Option<bool>,
}

pub(crate) fn run(args: &[OsString]) -> Result {
    let [source_flag, sources, input_flag, input, rest @ ..] = args else {
        return Err(usage().into());
    };
    if source_flag != "--sources" {
        return Err(usage().into());
    }
    match rest {
        [] if input_flag == "--candidates" => {
            let index = curate(read(Path::new(sources))?, read(Path::new(input))?)?;
            io::stdout().lock().write_all(&index)?;
            Ok(())
        }
        #[cfg(unix)]
        [discover_flag, output, timestamp_flag, timestamp]
            if discover_flag == "--discover" && timestamp_flag == "--generated-at" =>
        {
            let first_party = match input_flag.to_str() {
                Some("--candidates") => discovery::FirstParty::Snapshot(read(Path::new(input))?),
                Some("--checkout") => discovery::FirstParty::Checkout(Path::new(input)),
                _ => return Err(usage().into()),
            };
            discovery::run(
                read(Path::new(sources))?,
                first_party,
                timestamp
                    .to_str()
                    .ok_or("invalid Skills snapshot timestamp")?,
                Path::new(output),
            )
        }
        _ => Err(usage().into()),
    }
}

fn usage() -> &'static str {
    concat!(
        "usage: cargo xtask skills-index --sources <declarations.json> --candidates <snapshot.json>",
        " [--discover <output.json> --generated-at <UTC timestamp>]",
        "\n       cargo xtask skills-index --sources <declarations.json> --checkout <directory>",
        " --discover <output.json> --generated-at <UTC timestamp>",
    )
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    if !fs::metadata(path)?.is_file() {
        return Err("skills-index inputs must be regular files".into());
    }
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("skills-index inputs must be regular files".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err("skills-index input exceeds 8 MiB".into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn declared_sources(
    declarations: Declarations,
) -> Result<BTreeMap<String, (SkillSourceSpec, bool)>> {
    if declarations.version != 1 {
        return Err("unsupported skills source declaration version".into());
    }
    let mut sources = BTreeMap::new();
    for source in declarations.sources {
        if !valid_catalog_id(&format!("{}/skill", source.id))
            || source.id.starts_with("registered-")
        {
            return Err("invalid curated source identifier".into());
        }
        let spec = source.source.normalized().ok_or("invalid curated source")?;
        if sources
            .insert(source.id, (spec, source.first_party))
            .is_some()
        {
            return Err("duplicate curated source identifier".into());
        }
    }

    Ok(sources)
}

fn curate(declarations: Declarations, index: Index) -> Result<Vec<u8>> {
    curate_declared(&declared_sources(declarations)?, index)
}

fn curate_declared(
    sources: &BTreeMap<String, (SkillSourceSpec, bool)>,
    index: Index,
) -> Result<Vec<u8>> {
    let mut skills = Vec::new();
    for mut skill in index.skills {
        let (source_id, _) = skill
            .entry
            .id
            .split_once('/')
            .ok_or("invalid curated skill identifier")?;
        if !valid_catalog_id(&skill.entry.id)
            || skill
                .source_id
                .as_deref()
                .is_some_and(|claimed| claimed != source_id)
        {
            return Err("invalid curated skill identifier".into());
        }
        let (source, first_party) = sources.get(source_id).ok_or("undeclared curated source")?;
        skill.entry.source = skill
            .entry
            .source
            .normalized()
            .ok_or("invalid curated skill reference")?;
        if !within_source(source, &skill.entry.source) {
            return Err("curated skill reference is outside its declared source".into());
        }
        skill.description = skill
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if skill.description.is_empty()
            || (!*first_party && skill.entry.stars.unwrap_or(0) < MIN_EXTERNAL_STARS)
        {
            continue;
        }
        skill.first_party = first_party.then_some(true);
        skill.source_id = Some(source_id.to_owned());
        skills.push(skill);
    }
    // The legacy generator chooses one described entry for a repeated ID.
    // Use a canonical reference and metadata order when multiple copies qualify.
    skills.sort_unstable_by(|left, right| {
        left.entry
            .id
            .cmp(&right.entry.id)
            .then_with(|| left.entry.source.path.cmp(&right.entry.source.path))
            .then_with(|| {
                left.entry
                    .source
                    .reference
                    .cmp(&right.entry.source.reference)
            })
            .then_with(|| left.entry.name.cmp(&right.entry.name))
            .then_with(|| left.description.cmp(&right.description))
            .then_with(|| left.tags.cmp(&right.tags))
            .then_with(|| left.format.cmp(&right.format))
            .then_with(|| left.provenance.cmp(&right.provenance))
            .then_with(|| left.entry.stars.cmp(&right.entry.stars))
            .then_with(|| left.entry.updated_at.cmp(&right.entry.updated_at))
    });
    skills.dedup_by(|left, right| left.entry.id == right.entry.id);
    let mut output = serde_json::to_vec(&Index {
        generated_at: index.generated_at,
        skills,
    })?;
    output.push(b'\n');
    if CuratedSkillSeed::decode(&output).is_none() {
        return Err("generated Skills index violates the runtime catalog schema".into());
    }
    Ok(output)
}

fn within_source(declaration: &SkillSourceSpec, skill: &SkillSourceSpec) -> bool {
    declaration.repo == skill.repo
        && declaration
            .reference
            .as_ref()
            .is_none_or(|reference| skill.reference.as_ref() == Some(reference))
        && declaration.path.as_deref().is_none_or(|base| {
            skill.path.as_deref().is_some_and(|path| {
                path == base
                    || path
                        .strip_prefix(base)
                        .is_some_and(|suffix| suffix.starts_with('/'))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn declarations() -> Declarations {
        serde_json::from_value(json!({
            "version": 1,
            "sources": [
                {"id": "cate", "repo": "0-AI-UG/cate", "path": "skills", "firstParty": true},
                {"id": "openai-plugins", "repo": "example/skills", "ref": "main", "path": "plugins"}
            ]
        }))
        .unwrap()
    }

    fn candidate(id: &str, path: &str, description: &str, stars: Option<u32>) -> Value {
        let (source, name) = id.split_once('/').unwrap();
        let repo = if source == "cate" {
            "0-AI-UG/cate"
        } else {
            "example/skills"
        };
        json!({
            "id": id, "name": name, "description": description, "stars": stars,
            "source": {"repo": repo, "ref": "main", "path": path},
            "sourceId": source, "tags": ["fixture"], "format": "skill-md", "provenance": "curated",
            "firstParty": true,
        })
    }

    fn curate_fixture(rows: Vec<Value>) -> Result<Vec<u8>> {
        curate(
            declarations(),
            serde_json::from_value(json!({
                "generatedAt": "2026-09-29T13:03:10.640Z",
                "skills": rows,
            }))?,
        )
    }

    #[test]
    fn skills_index_curates_pinned_sources_and_enforces_both_quality_floors() {
        let rows = vec![
            candidate(
                "openai-plugins/below",
                "plugins/below",
                "Described",
                Some(9_999),
            ),
            candidate("cate/blank", "skills/blank", "", Some(15_000)),
            candidate("cate/whitespace", "skills/whitespace", " \n\t ", None),
            candidate(
                "openai-plugins/no-description",
                "plugins/no-description",
                "",
                Some(50_000),
            ),
            candidate(
                "openai-plugins/missing-stars",
                "plugins/missing-stars",
                "Described",
                None,
            ),
            candidate(
                "openai-plugins/demoted",
                "plugins/demoted",
                "Described",
                Some(7_000),
            ),
            candidate(
                "openai-plugins/minimum",
                "plugins/primary",
                "External skill",
                Some(10_000),
            ),
            candidate(
                "openai-plugins/minimum",
                "plugins/secondary",
                "",
                Some(10_000),
            ),
            candidate(
                "openai-plugins/minimum",
                "plugins/secondary",
                "Another copy",
                Some(10_000),
            ),
            candidate("cate/owned", "skills/owned", "Own \n description", Some(3)),
        ];
        let expected = curate_fixture(rows.clone()).unwrap();
        assert_eq!(
            expected,
            curate_fixture(rows.into_iter().rev().collect()).unwrap()
        );
        let index: Value = serde_json::from_slice(&expected).unwrap();
        let items = index["skills"].as_array().unwrap();
        assert_eq!(index["generatedAt"], "2026-09-29T13:03:10.640Z");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "cate/owned");
        assert_eq!(items[0]["description"], "Own description");
        assert_eq!(items[0]["firstParty"], true);
        assert_eq!(items[0]["sourceId"], "cate");
        assert_eq!(items[0]["tags"], json!(["fixture"]));
        assert_eq!(items[1]["id"], "openai-plugins/minimum");
        assert_eq!(items[1]["source"]["path"], "plugins/primary");
        assert!(items[1].get("firstParty").is_none());
        assert_eq!(CuratedSkillSeed::decode(&expected).unwrap().skills.len(), 2);
    }

    #[test]
    fn skills_index_rejects_source_mismatch_and_duplicate_runtime_references() {
        let misplaced = candidate(
            "openai-plugins/misplaced",
            "plugins-elsewhere/item",
            "Description",
            Some(10_000),
        );
        assert!(curate_fixture(vec![misplaced]).is_err());
        let mut wrong_ref = candidate(
            "openai-plugins/wrong-ref",
            "plugins/item",
            "Description",
            Some(10_000),
        );
        wrong_ref["source"]["ref"] = json!("other");
        assert!(curate_fixture(vec![wrong_ref]).is_err());
        let rows = vec![
            candidate(
                "openai-plugins/copy",
                "plugins/item",
                "Description",
                Some(10_000),
            ),
            candidate(
                "openai-plugins/other",
                "plugins/item",
                "Description",
                Some(10_000),
            ),
        ];
        assert!(curate_fixture(rows).is_err());
    }
}
