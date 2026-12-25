//! Builds the Skills index the app reads: every repository of
//! `assets/registry/sources.json` is crawled, and what passes the quality
//! floors is written, a line a skill. The skills-index workflow publishes it.

use crate::Result;
use cate_model::skills::{Frontmatter, slug};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinSet};

/// The least stars of a repository nobody vouches for.
const MIN_STARS: u64 = 10_000;
const READS_AT_ONCE: usize = 8;
const SOURCES_AT_ONCE: usize = 6;
const TRIES: u32 = 3;
const DEADLINE: Duration = Duration::from_secs(20);
const MAX_TREE_BYTES: usize = 32 * 1024 * 1024;
const MAX_SKILL_BYTES: usize = 1024 * 1024;
const TOKEN: &str = "CATE_SKILLS_GITHUB_TOKEN";

/// What was read, or why not.
type Read<T> = std::result::Result<T, String>;

#[derive(Deserialize)]
struct Declarations {
    sources: Vec<Source>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    id: String,
    repo: String,
    #[serde(rename = "ref")]
    reference: Option<String>,
    #[serde(default)]
    path: String,
    /// Cate's own, read from the checkout.
    #[serde(default)]
    first_party: bool,
    /// The maker of a tool publishes the skills for it: no star floor.
    #[serde(default)]
    trusted: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    generated_at: String,
    skills: Vec<Skill>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct Skill {
    id: String,
    name: String,
    description: String,
    tags: Vec<String>,
    format: String,
    source: Origin,
    #[serde(skip_serializing_if = "Option::is_none")]
    stars: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
    provenance: String,
    source_id: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    first_party: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
struct Origin {
    repo: String,
    #[serde(rename = "ref")]
    reference: String,
    path: String,
}

pub(crate) fn run(args: &[OsString]) -> Result {
    let usage = "usage: cargo xtask skills-index --checkout <directory> --generated-at <UTC timestamp> [source id]...";
    let [checkout_flag, checkout, time_flag, generated_at, only @ ..] = args else {
        return Err(usage.into());
    };
    let (Some(generated_at), true) = (
        generated_at.to_str(),
        checkout_flag == "--checkout" && time_flag == "--generated-at",
    ) else {
        return Err(usage.into());
    };
    let only: BTreeSet<_> = only.iter().filter_map(|id| id.to_str()).collect();
    let github = Github::new(
        "https://api.github.com/",
        "https://raw.githubusercontent.com/",
        std::env::var(TOKEN).ok().filter(|token| !token.is_empty()),
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(build(github, Path::new(checkout), generated_at, &only))
}

/// Writes the index of `checkout` anew; `only` reads just those sources.
async fn build(
    github: Github,
    checkout: &Path,
    generated_at: &str,
    only: &BTreeSet<&str>,
) -> Result {
    let registry = checkout.join("assets/registry");
    let sources: Declarations = serde_json::from_slice(&fs::read(registry.join("sources.json"))?)?;
    let file = registry.join("skills-index.json");
    let previous: Index = match fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => Index::default(),
        Err(cause) => return Err(cause.into()),
    };
    let github = Arc::new(github);
    let turns = Arc::new(Semaphore::new(SOURCES_AT_ONCE));
    let mut crawls = JoinSet::new();
    let mut found = BTreeMap::new();
    for source in &sources.sources {
        if !only.is_empty() && !only.contains(source.id.as_str()) {
            continue;
        }
        if source.first_party {
            found.insert(source.id.clone(), own_skills(checkout, source));
            continue;
        }
        let (github, turns, source) = (Arc::clone(&github), Arc::clone(&turns), source.clone());
        crawls.spawn(async move {
            let _turn = turns.acquire_owned().await;
            let skills = github.skills(&source).await;
            (source.id, skills)
        });
    }
    while let Some(crawl) = crawls.join_next().await {
        let (id, skills) = crawl?;
        found.insert(id, skills);
    }
    let mut skills = Vec::new();
    for source in &sources.sources {
        match found.remove(&source.id) {
            Some(crawled) => {
                let (given, warning) = found_or_kept(source, crawled, &previous.skills);
                println!("{}: {} skills", source.repo, given.len());
                if let Some(warning) = warning {
                    println!("{warning}");
                }
                skills.extend(given);
            }
            None => skills.extend(of(source, &previous.skills)),
        }
    }
    let skills = curate(skills, &sources.sources);
    let count = skills.len();
    fs::write(&file, encode(generated_at, &skills)?)?;
    println!("Wrote {count} skills");
    Ok(())
}

fn of(source: &Source, skills: &[Skill]) -> Vec<Skill> {
    let own = skills.iter().filter(|skill| skill.source_id == source.id);
    own.cloned().collect()
}

/// What a source gives the index: what was found, else what the last index had
/// of it, so a repository that failed, moved or changed its layout does not
/// drop out unseen. The warning shows on the workflow run.
fn found_or_kept(
    source: &Source,
    found: Read<Vec<Skill>>,
    previous: &[Skill],
) -> (Vec<Skill>, Option<String>) {
    let why = match found {
        Ok(found) if !found.is_empty() => return (found, None),
        Ok(_) => format!("no SKILL.md under \"{}\"", source.path),
        Err(cause) => cause,
    };
    let kept = of(source, previous);
    let warning = format!(
        "::warning title=Skill source {}::{why}; kept {} skills of the last index",
        source.repo,
        kept.len()
    );
    (kept, Some(warning))
}

/// One entry per ID, those with a description, from repositories with enough
/// stars. Cate's own and trusted sources need no stars.
fn curate(skills: Vec<Skill>, sources: &[Source]) -> Vec<Skill> {
    let mut by_id = BTreeMap::<String, Skill>::new();
    for skill in skills {
        // The same skill may lie at two paths, one of them without a
        // description.
        let known = by_id.get(&skill.id);
        if known.is_none_or(|known| known.description.is_empty()) {
            by_id.insert(skill.id.clone(), skill);
        }
    }
    let source = |skill: &Skill| sources.iter().find(|source| source.id == skill.source_id);
    let described = by_id
        .into_values()
        .filter(|skill| !skill.description.is_empty());
    described
        .filter_map(|mut skill| {
            let source = source(&skill)?;
            let vouched = source.first_party || source.trusted;
            skill.first_party = source.first_party;
            (vouched || skill.stars.unwrap_or(0) >= MIN_STARS).then_some(skill)
        })
        .collect()
}

/// A line a skill: small to fetch, and a diff shows what changed.
fn encode(generated_at: &str, skills: &[Skill]) -> Result<String> {
    let lines = skills.iter().map(serde_json::to_string);
    let lines = lines.collect::<serde_json::Result<Vec<_>>>()?.join(",\n");
    let generated_at = serde_json::to_string(generated_at)?;
    Ok(format!(
        "{{\"generatedAt\":{generated_at},\"skills\":[\n{lines}\n]}}\n"
    ))
}

/// The folder of a skill of the source: under its path, and in no hidden
/// folder or test fixture there (a repository's own tooling, copies for one
/// agent, retired skills).
fn skill_folder<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    let folder = match path.strip_suffix("SKILL.md")? {
        "" => "",
        folder => folder.strip_suffix('/')?,
    };
    let below = match (base, folder.strip_prefix(base)?) {
        ("", below) | (_, below @ "") => below,
        (_, below) => below.strip_prefix('/')?,
    };
    let skipped = |part: &str| {
        part.starts_with('.')
            || matches!(
                part,
                "test" | "tests" | "fixtures" | "node_modules" | "deprecated"
            )
    };
    (!below.split('/').any(skipped)).then_some(folder)
}

fn skill(source: &Source, reference: &str, folder: &str, text: &str, repo: &Repository) -> Skill {
    let read = Frontmatter::parse(text);
    let place = if folder.is_empty() {
        &source.repo
    } else {
        folder
    };
    let last = place.rsplit('/').next().unwrap_or(place);
    let name = read.name().unwrap_or(last).to_owned();
    Skill {
        id: format!("{}/{}", source.id, slug(&name)),
        name,
        description: read.description(),
        tags: read.tags(),
        format: "skill-md".into(),
        source: Origin {
            repo: source.repo.clone(),
            reference: reference.to_owned(),
            path: folder.to_owned(),
        },
        stars: repo.stargazers_count,
        updated_at: repo.pushed_at.clone(),
        provenance: "curated".into(),
        source_id: source.id.clone(),
        first_party: false,
    }
}

/// GitHub cuts the list of files of a large repository short, and Cate is one,
/// so its own skills are read from the checkout.
fn own_skills(checkout: &Path, source: &Source) -> Read<Vec<Skill>> {
    let shown = |cause: std::io::Error| cause.to_string();
    let mut found = Vec::new();
    let mut folders = vec![source.path.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(checkout.join(&folder)).map_err(shown)? {
            let entry = entry.map_err(shown)?;
            let path = format!("{folder}/{}", entry.file_name().to_string_lossy());
            if entry.file_type().map_err(shown)?.is_dir() {
                folders.push(path);
            } else if let Some(folder) = skill_folder(&path, &source.path) {
                let text = fs::read_to_string(entry.path()).map_err(shown)?;
                let reference = source.reference.as_deref().unwrap_or("main");
                found.push(skill(
                    source,
                    reference,
                    folder,
                    &text,
                    &Repository::default(),
                ));
            }
        }
    }
    Ok(found)
}

#[derive(Default, Deserialize)]
struct Repository {
    default_branch: Option<String>,
    stargazers_count: Option<u64>,
    pushed_at: Option<String>,
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    mode: String,
}

struct Github {
    client: Client,
    api: Url,
    raw: Url,
    token: Option<String>,
}

impl Github {
    fn new(api: &str, raw: &str, token: Option<String>) -> Result<Self> {
        Ok(Self {
            // Sent on to another host, a request leaves the token behind.
            client: Client::builder()
                .https_only(api.starts_with("https:"))
                .no_proxy()
                .timeout(DEADLINE)
                .user_agent("Cate-skills-index")
                .build()?,
            api: Url::parse(api)?,
            raw: Url::parse(raw)?,
            token,
        })
    }

    /// A few tries: one lost answer among thousands must not cost a skill.
    async fn read(&self, url: Url, limit: usize) -> Read<Vec<u8>> {
        let mut tries = 0;
        loop {
            tries += 1;
            let mut request = self.client.get(url.clone());
            if let Some(token) = &self.token {
                request = request.bearer_auth(token);
            }
            let again = match request.send().await {
                Ok(answer) => {
                    let status = answer.status();
                    if status == StatusCode::OK {
                        return body(answer, limit).await;
                    }
                    let passes =
                        status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
                    if !passes {
                        return Err(format!("GitHub {} for {url}", status.as_u16()));
                    }
                    format!("GitHub {} for {url}", status.as_u16())
                }
                Err(_) => format!("GitHub did not answer for {url}"),
            };
            if tries == TRIES {
                return Err(again);
            }
            tokio::time::sleep(Duration::from_secs(tries.into())).await;
        }
    }

    async fn json<T: DeserializeOwned>(&self, url: Url) -> Read<T> {
        let bytes = self.read(url.clone(), MAX_TREE_BYTES).await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| format!("GitHub's answer for {url} is no answer"))
    }

    async fn skills(self: Arc<Self>, source: &Source) -> Read<Vec<Skill>> {
        let repo = below(
            &self.api,
            ["repos"].into_iter().chain(source.repo.split('/')),
        );
        let info: Repository = self.json(repo.clone()).await.unwrap_or_default();
        let branch = source
            .reference
            .clone()
            .or_else(|| info.default_branch.clone());
        let branch = branch.unwrap_or_else(|| "main".into());
        let mut url = below(&repo, ["git", "trees", &branch]);
        url.set_query(Some("recursive=1"));
        let tree: Tree = self.json(url).await?;
        let files = tree.tree.into_iter();
        let files = files.filter(|member| member.kind == "blob" && member.mode != "120000");
        let paths: Vec<_> = files
            .map(|member| member.path)
            .filter(|path| skill_folder(path, &source.path).is_some())
            .collect();
        let turns = Arc::new(Semaphore::new(READS_AT_ONCE));
        let mut reads = JoinSet::new();
        for (place, path) in paths.iter().enumerate() {
            let parts = source.repo.split('/').chain([branch.as_str()]);
            let url = below(&self.raw, parts.chain(path.split('/')));
            let (github, turns) = (Arc::clone(&self), Arc::clone(&turns));
            reads.spawn(async move {
                let _turn = turns.acquire_owned().await;
                (place, github.read(url, MAX_SKILL_BYTES).await)
            });
        }
        let mut texts = BTreeMap::new();
        while let Some(read) = reads.join_next().await {
            let (place, text) = read.map_err(|cause| cause.to_string())?;
            // One that cannot be read has no description, so it is left out.
            texts.insert(place, text.unwrap_or_default());
        }
        let skills = paths.iter().zip(texts.values()).map(|(path, text)| {
            let folder = skill_folder(path, &source.path).unwrap_or_default();
            skill(
                source,
                &branch,
                folder,
                &String::from_utf8_lossy(text),
                &info,
            )
        });
        Ok(skills.collect())
    }
}

async fn body(mut answer: reqwest::Response, limit: usize) -> Read<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(|cause| cause.to_string())? {
        if chunk.len() > limit - bytes.len() {
            return Err(format!("{} is too large", answer.url()));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn below<'a>(base: &Url, parts: impl IntoIterator<Item = &'a str>) -> Url {
    let mut url = base.clone();
    if let Ok(mut path) = url.path_segments_mut() {
        path.pop_if_empty().extend(parts);
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::GitHubStandIn;

    fn source(id: &str, vouched: &str) -> Source {
        Source {
            id: id.into(),
            repo: format!("acme/{id}"),
            reference: None,
            path: String::new(),
            first_party: vouched == "own",
            trusted: vouched == "trusted",
        }
    }

    fn entry(source: &str, name: &str, description: &str, stars: u64) -> Skill {
        Skill {
            id: format!("{source}/{name}"),
            name: name.into(),
            description: description.into(),
            source_id: source.into(),
            stars: Some(stars),
            ..Default::default()
        }
    }

    fn ids(skills: &[Skill]) -> Vec<&str> {
        skills.iter().map(|skill| skill.id.as_str()).collect()
    }

    #[test]
    fn only_vouched_sources_need_no_stars_and_all_need_a_description() {
        let sources = [
            source("cate", "own"),
            source("maker", "trusted"),
            source("other", ""),
        ];
        let all = |stars| {
            let sources = sources.iter().map(|source| source.id.as_str());
            sources.flat_map(move |id| {
                [
                    entry(id, "told", "Told.", stars),
                    entry(id, "blank", "", stars),
                ]
            })
        };
        let few = curate(all(9_999).collect(), &sources);
        assert_eq!(ids(&few), ["cate/told", "maker/told"]);
        assert_eq!([few[0].first_party, few[1].first_party], [true, false]);
        assert_eq!(curate(all(10_000).collect(), &sources).len(), 3);
        let twice = vec![entry("cate", "a", "", 0), entry("cate", "a", "Told.", 0)];
        assert_eq!(curate(twice, &sources)[0].description, "Told.");
    }

    #[test]
    fn a_source_that_gives_nothing_keeps_its_last_entries_with_a_warning() {
        let last = [entry("a", "x", "X.", 1), entry("b", "y", "Y.", 1)];
        let a = source("a", "");
        let (given, warning) = found_or_kept(&a, Ok(vec![entry("a", "z", "Z.", 1)]), &last);
        assert_eq!((ids(&given), warning), (vec!["a/z"], None));
        for (found, why) in [
            (Ok(Vec::new()), "::no SKILL.md under \"\"; kept 1"),
            (Err("GitHub 500".to_owned()), "::GitHub 500; kept 1"),
        ] {
            let (given, warning) = found_or_kept(&a, found, &last);
            assert_eq!(ids(&given), ["a/x"]);
            let warning = warning.unwrap();
            assert!(warning.starts_with("::warning title=Skill source acme/a"));
            assert!(warning.contains(why), "{warning}");
        }
    }

    #[test]
    fn hidden_test_and_retired_folders_below_the_path_hold_no_skills() {
        for (path, base, folder) in [
            ("SKILL.md", "", Some("")),
            ("a/SKILL.md", "", Some("a")),
            ("a/README.md", "", None),
            ("a/MY-SKILL.md", "", None),
            (".claude/skills/b/SKILL.md", "", None),
            ("test/fixtures/c/SKILL.md", "", None),
            ("deprecated/d/SKILL.md", "", None),
            (
                "skills/.curated/a/SKILL.md",
                "skills/.curated",
                Some("skills/.curated/a"),
            ),
            (
                "skills/.curated/SKILL.md",
                "skills/.curated",
                Some("skills/.curated"),
            ),
            ("skills/.system/b/SKILL.md", "skills/.curated", None),
            ("skills-old/b/SKILL.md", "skills", None),
        ] {
            assert_eq!(skill_folder(path, base), folder, "{path}");
        }
    }

    const PDF: &str =
        "---\nname: PDF Tools\ndescription: >\n  Reads\n  PDFs.\ntags: [pdf, office]\n---\n";

    fn checkout(sources: serde_json::Value, last: &[Skill]) -> tempfile::TempDir {
        let checkout = tempfile::tempdir().unwrap();
        let registry = checkout.path().join("assets/registry");
        fs::create_dir_all(&registry).unwrap();
        let sources = serde_json::json!({"version": 1, "sources": sources});
        fs::write(registry.join("sources.json"), sources.to_string()).unwrap();
        let last = encode("2026-12-01T00:00:00Z", last).unwrap();
        fs::write(registry.join("skills-index.json"), last).unwrap();
        checkout
    }

    fn github(stand_in: &GitHubStandIn) -> Github {
        let host = format!("http://127.0.0.1:{}", stand_in.port());
        Github::new(&format!("{host}/api/"), &format!("{host}/raw/"), None).unwrap()
    }

    fn built(checkout: &Path) -> Index {
        let file = checkout.join("assets/registry/skills-index.json");
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn the_index_holds_what_github_and_the_checkout_have_and_survives_lost_answers() {
        let stand_in = GitHubStandIn::start().unwrap();
        stand_in
            .commit(
                "acme/docs",
                20_000,
                &[
                    ("skills/pdf/SKILL.md", PDF),
                    ("skills/tests/x/SKILL.md", PDF),
                ],
            )
            .unwrap();
        // The first answer is lost.
        stand_in.refuse_once(502);
        let checkout = checkout(
            serde_json::json!([
                {"id": "cate", "repo": "acme/cate", "path": "skills", "firstParty": true},
                {"id": "docs", "repo": "acme/docs", "path": "skills"},
                {"id": "gone", "repo": "acme/gone", "trusted": true},
            ]),
            &[entry("gone", "kept", "Kept.", 1)],
        );
        let own = checkout.path().join("skills/own");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("SKILL.md"), "---\ndescription: Own.\n---\n").unwrap();
        let none = BTreeSet::new();
        build(
            github(&stand_in),
            checkout.path(),
            "2026-12-25T00:00:00Z",
            &none,
        )
        .await
        .unwrap();
        let index = built(checkout.path());
        assert_eq!(index.generated_at, "2026-12-25T00:00:00Z");
        assert_eq!(
            ids(&index.skills),
            ["cate/own", "docs/pdf-tools", "gone/kept"]
        );
        let pdf = &index.skills[1];
        assert_eq!(
            (pdf.name.as_str(), pdf.description.as_str()),
            ("PDF Tools", "Reads PDFs.")
        );
        assert_eq!(pdf.tags, ["pdf", "office"]);
        assert_eq!(pdf.source.reference, "main");
        assert_eq!(pdf.source.path, "skills/pdf");
        assert_eq!(pdf.stars, Some(20_000));
        assert!(index.skills[0].first_party);
    }

    #[tokio::test]
    async fn eight_skills_are_read_at_once() {
        let stand_in = GitHubStandIn::start().unwrap();
        let paths: Vec<_> = (0..20).map(|at| format!("{at}/SKILL.md")).collect();
        let files: Vec<_> = paths.iter().map(|path| (path.as_str(), PDF)).collect();
        stand_in.commit("acme/many", 20_000, &files).unwrap();
        let read = tokio::spawn({
            let github = Arc::new(github(&stand_in));
            async move { github.skills(&source("many", "")).await }
        });
        let most = tokio::time::timeout(Duration::from_secs(20), read);
        assert_eq!(most.await.unwrap().unwrap().unwrap().len(), 20);
        assert!(stand_in.most_at_once() <= READS_AT_ONCE);
        assert!(stand_in.most_at_once() > 1);
    }
}
