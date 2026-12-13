use super::{
    Candidate, Declarations, Index, MAX_INPUT_BYTES, MIN_EXTERNAL_STARS, Result, curate_declared,
    declared_sources, within_source,
};
use cate_protocol::skill_rpc::{CuratedSkillSeedEntry, MAX_SKILL_SOURCES, SkillSourceSpec};
use gix_hash::{Kind, ObjectId, hasher};
use reqwest::{Client, StatusCode, Url, header::HeaderValue};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::BTreeSet,
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::{Duration, SystemTime},
};

mod local;
#[cfg(test)]
mod tests;

const MAX_METADATA_BYTES: usize = 1024 * 1024;
const MAX_TREE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SKILL_BYTES: usize = 128 * 1024;
const MAX_DISCOVERED_SKILLS: usize = 4096;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

pub(super) enum FirstParty<'a> {
    Snapshot(Index),
    Checkout(&'a Path),
}

pub(super) fn run(
    declarations: Declarations,
    first_party: FirstParty<'_>,
    generated_at: &str,
    output: &Path,
) -> Result {
    let authorization = match env::var("CATE_SKILLS_GITHUB_TOKEN") {
        Ok(token) => Some(authorization_header(&token)?),
        Err(env::VarError::NotPresent) => None,
        Err(env::VarError::NotUnicode(_)) => {
            return Err("invalid CATE_SKILLS_GITHUB_TOKEN".into());
        }
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let github = Github::new(
                Url::parse("https://api.github.com/")?,
                Url::parse("https://raw.githubusercontent.com/")?,
                authorization,
            )?;
            discover_and_publish(&github, declarations, first_party, generated_at, output).await
        })
}

fn authorization_header(token: &str) -> Result<HeaderValue> {
    if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("invalid CATE_SKILLS_GITHUB_TOKEN".into());
    }
    let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))?;
    authorization.set_sensitive(true);
    Ok(authorization)
}

async fn discover_and_publish(
    github: &Github,
    declarations: Declarations,
    first_party: FirstParty<'_>,
    generated_at: &str,
    output: &Path,
) -> Result {
    let mut sources = declared_sources(declarations)?;
    if sources.len() > MAX_SKILL_SOURCES {
        return Err("too many declared skill sources".into());
    }
    let mut candidates = Candidates::new();
    match first_party {
        FirstParty::Snapshot(snapshot) => {
            for skill in snapshot.skills.into_iter().filter(|skill| {
                skill
                    .entry
                    .id
                    .split_once('/')
                    .and_then(|(id, _)| sources.get(id))
                    .is_some_and(|(_, first_party)| *first_party)
            }) {
                charge_candidate(&mut candidates.budget, &skill)?;
                candidates.skills.push(skill);
            }
        }
        FirstParty::Checkout(checkout) => local::collect(checkout, &sources, &mut candidates)?,
    }
    tokio::time::timeout(DISCOVERY_TIMEOUT, async {
        for (id, (source, first_party)) in &mut sources {
            if !*first_party {
                *source = github.collect(id, source, &mut candidates).await?;
            }
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await??;
    let index = curate_declared(
        &sources,
        Index {
            generated_at: generated_at.to_owned(),
            skills: candidates.skills,
        },
    )?;
    publish(output, &index)
}

struct Candidates {
    skills: Vec<Candidate>,
    budget: usize,
}

impl Candidates {
    fn new() -> Self {
        Self {
            skills: Vec::new(),
            budget: MAX_INPUT_BYTES as usize,
        }
    }

    fn push(&mut self, candidate: Candidate) -> Result {
        if self.skills.len() >= MAX_DISCOVERED_SKILLS {
            return Err("too many discovered Skills candidates".into());
        }
        charge_candidate(&mut self.budget, &candidate)?;
        self.skills.push(candidate);
        Ok(())
    }
}

struct Github {
    client: Client,
    api: Url,
    raw: Url,
    authorization: Option<HeaderValue>,
}

impl Github {
    fn new(api: Url, raw: Url, authorization: Option<HeaderValue>) -> Result<Self> {
        let client = Client::builder()
            .https_only(api.scheme() == "https" && raw.scheme() == "https")
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .http1_only()
            .user_agent("Cate-skills-index")
            .build()?;
        Ok(Self {
            client,
            api,
            raw,
            authorization,
        })
    }

    async fn json<T: DeserializeOwned>(&self, url: Url, limit: usize) -> Result<T> {
        Ok(serde_json::from_slice(
            &self.bytes(url, limit, true).await?,
        )?)
    }

    async fn bytes(&self, url: Url, limit: usize, api: bool) -> Result<Vec<u8>> {
        let request = || {
            let request = self.client.get(url.clone());
            if api {
                let request = request
                    .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                    .header("X-GitHub-Api-Version", "2026-03-10");
                if let Some(authorization) = &self.authorization
                    && url.origin() == self.api.origin()
                {
                    request.header(reqwest::header::AUTHORIZATION, authorization.clone())
                } else {
                    request
                }
            } else {
                request
            }
        };
        let mut response = request().send().await?;
        if let Some(delay) = retry_delay(&response)
            && delay <= MAX_RETRY_DELAY
        {
            tokio::time::sleep(delay).await;
            response = request().send().await?;
        }
        if response.status() != StatusCode::OK {
            return Err(format!("Skills discovery received {} at {url}", response.status()).into());
        }
        if response
            .content_length()
            .is_some_and(|length| length > limit as u64)
        {
            return Err(format!("Skills response exceeded its size limit at {url}").into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > limit - bytes.len() {
                return Err(format!("Skills response exceeded its size limit at {url}").into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn collect(
        &self,
        source_id: &str,
        source: &SkillSourceSpec,
        candidates: &mut Candidates,
    ) -> Result<SkillSourceSpec> {
        let (owner, repo) = source
            .repo
            .split_once('/')
            .ok_or("invalid declared repository")?;
        let repository = with_segments(&self.api, ["repos", owner, repo])?;
        let metadata: Repository = self.json(repository.clone(), MAX_METADATA_BYTES).await?;
        if metadata.private {
            return Err(format!("GitHub repository for {source_id} is private").into());
        }
        if metadata.stargazers_count < MIN_EXTERNAL_STARS {
            return Ok(source.clone());
        }
        let reference = source
            .reference
            .as_deref()
            .unwrap_or(&metadata.default_branch);
        let reference_spec = SkillSourceSpec {
            reference: Some(reference.to_owned()),
            ..source.clone()
        }
        .normalized()
        .filter(|spec| spec.reference.is_some())
        .ok_or("invalid GitHub repository ref")?;
        let url = with_segments(
            &repository,
            [
                "commits",
                reference_spec.reference.as_deref().expect("validated ref"),
            ],
        )?;
        let commit: Commit = self.json(url, MAX_METADATA_BYTES).await?;
        if !valid_oid(&commit.sha)
            || !valid_oid(&commit.commit.tree.sha)
            || (valid_oid(reference) && !reference.eq_ignore_ascii_case(&commit.sha))
        {
            return Err(format!("GitHub returned an unexpected commit for {source_id}").into());
        }
        let mut url = with_segments(&repository, ["git", "trees", &commit.commit.tree.sha])?;
        url.query_pairs_mut().append_pair("recursive", "1");
        let tree: Tree = self.json(url, MAX_TREE_BYTES).await?;
        if tree.truncated || !tree.sha.eq_ignore_ascii_case(&commit.commit.tree.sha) {
            return Err(format!(
                "GitHub returned an incomplete or unexpected tree for {source_id}"
            )
            .into());
        }
        // Bind publication to the same immutable commit used to read the skill files.
        let pinned_source = SkillSourceSpec {
            reference: Some(commit.sha.clone()),
            ..reference_spec
        };

        let mut paths = BTreeSet::new();
        for item in tree.tree {
            let (directory, name) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
            if item.kind != "blob"
                || !matches!(item.mode.as_str(), "100644" | "100755")
                || name != "SKILL.md"
            {
                continue;
            }
            let spec = SkillSourceSpec {
                path: (!directory.is_empty()).then(|| directory.to_owned()),
                ..pinned_source.clone()
            };
            if !within_source(&pinned_source, &spec) {
                continue;
            }
            if !paths.insert(item.path.clone()) || item.path.starts_with('/') {
                return Err(format!(
                    "GitHub returned duplicate or invalid skill paths for {source_id}"
                )
                .into());
            }
            let spec = spec.normalized().ok_or("invalid discovered skill path")?;
            let size = item
                .size
                .ok_or("GitHub omitted the discovered skill blob size")?;
            if size > MAX_SKILL_BYTES {
                return Err(
                    format!("GitHub skill blob exceeds its size limit for {source_id}").into(),
                );
            }
            let expected_blob = item
                .sha
                .as_deref()
                .and_then(|sha| ObjectId::from_hex(sha.as_bytes()).ok())
                .filter(|oid| oid.kind() == Kind::Sha1 && !oid.is_null())
                .ok_or_else(|| {
                    format!("GitHub returned a missing or invalid skill blob ID for {source_id}")
                })?;
            let url = with_segments(
                &self.raw,
                [owner, repo, &commit.sha]
                    .into_iter()
                    .chain(item.path.split('/')),
            )?;
            let bytes = self.bytes(url, size, false).await?;
            if bytes.len() != size {
                return Err(format!(
                    "GitHub skill blob size does not match the tree for {source_id}"
                )
                .into());
            }
            if git_blob_id(&bytes)? != expected_blob {
                return Err(format!(
                    "GitHub skill blob ID does not match the tree for {source_id}"
                )
                .into());
            }
            let contents = String::from_utf8(bytes)?;
            candidates.push(discovered_candidate(
                source_id,
                spec,
                frontmatter(&contents).unwrap_or_default(),
                Some(&metadata),
            ))?;
        }
        Ok(pinned_source)
    }
}

fn discovered_candidate(
    source_id: &str,
    source: SkillSourceSpec,
    fields: Fields,
    metadata: Option<&Repository>,
) -> Candidate {
    let name = fields
        .name
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            source
                .path
                .as_deref()
                .unwrap_or(&source.repo)
                .rsplit('/')
                .next()
                .expect("split always produces a segment")
                .to_owned()
        });
    Candidate {
        entry: CuratedSkillSeedEntry {
            id: format!("{source_id}/{}", slug(&name)),
            name,
            // Published once, beside the entry.
            description: None,
            source,
            stars: metadata.map(|metadata| metadata.stargazers_count),
            updated_at: metadata.and_then(|metadata| metadata.pushed_at.clone()),
        },
        description: fields.description,
        tags: fields.tags,
        format: Some("skill-md".into()),
        provenance: Some("curated".into()),
        source_id: Some(source_id.to_owned()),
        first_party: None,
    }
}

fn charge_candidate(budget: &mut usize, candidate: &Candidate) -> Result {
    let bytes = serde_json::to_vec(candidate)?.len() + 1;
    *budget = budget
        .checked_sub(bytes)
        .ok_or("discovered Skills metadata exceeds 8 MiB")?;
    Ok(())
}

fn with_segments<'a>(base: &Url, segments: impl IntoIterator<Item = &'a str>) -> Result<Url> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| "invalid GitHub origin")?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

fn retry_delay(response: &reqwest::Response) -> Option<Duration> {
    let headers = response.headers();
    let seconds = |name: &str| headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
    if response.status() != StatusCode::TOO_MANY_REQUESTS
        && (response.status() != StatusCode::FORBIDDEN
            || !(headers.contains_key(reqwest::header::RETRY_AFTER)
                || headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|value| value == "0")))
    {
        return None;
    }
    seconds("retry-after")
        .or_else(|| {
            let reset = seconds("x-ratelimit-reset")?;
            let now = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()?;
            Some(reset.saturating_sub(now.as_secs()))
        })
        .map(Duration::from_secs)
}

fn valid_oid(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn git_blob_id(bytes: &[u8]) -> Result<ObjectId> {
    let mut hash = hasher(Kind::Sha1);
    hash.update(format!("blob {}\0", bytes.len()).as_bytes());
    hash.update(bytes);
    Ok(hash.try_finalize()?)
}

#[derive(Deserialize)]
struct Repository {
    default_branch: String,
    private: bool,
    stargazers_count: u32,
    pushed_at: Option<String>,
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
    commit: CommitMetadata,
}

#[derive(Deserialize)]
struct CommitMetadata {
    tree: TreeIdentity,
}

#[derive(Deserialize)]
struct TreeIdentity {
    sha: String,
}

#[derive(Deserialize)]
struct Tree {
    sha: String,
    truncated: bool,
    tree: Vec<TreeEntry>,
}

#[derive(Deserialize)]
struct TreeEntry {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<usize>,
    sha: Option<String>,
}

#[derive(Default)]
struct Fields {
    name: Option<String>,
    description: String,
    tags: Vec<String>,
}

fn frontmatter(contents: &str) -> Option<Fields> {
    let mut fields = Fields::default();
    let mut lines = contents.lines();
    if lines.next() != Some("---") {
        return Some(fields);
    }
    let end = lines.clone().position(|line| line == "---")?;
    let mut lines = lines.take(end).peekable();
    while let Some(line) = lines.next() {
        let Some((key, raw)) = line.split_once(':') else {
            continue;
        };
        let raw = raw.trim();
        let block = matches!(raw, "|" | "|-" | "|+" | ">" | ">-" | ">+");
        let value = if block || (key == "description" && !raw.starts_with(['"', '\''])) {
            let mut value = if block { String::new() } else { raw.to_owned() };
            while lines
                .peek()
                .is_some_and(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
            {
                value.push(' ');
                value.push_str(lines.next().expect("peeked line"));
            }
            value.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            raw.trim_matches(['"', '\'']).to_owned()
        };
        match key {
            "name" => fields.name = Some(value),
            "description" => fields.description = value,
            "tags" => {
                fields.tags = value
                    .trim_matches(['[', ']'])
                    .split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            _ => {}
        }
    }
    Some(fields)
}

fn slug(name: &str) -> String {
    let mut slug = name
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    slug.truncate(64);
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "skill".into()
    } else {
        slug.into()
    }
}

fn publish(output: &Path, bytes: &[u8]) -> Result {
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let timestamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let staging = parent.join(format!(
        ".cate-skills-{}-{timestamp:x}.tmp",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staging)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&staging, output)
    })();
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result.map_err(Into::into)
}
