//! The catalog as the skills menu shows it: searched, filtered, ordered and
//! grouped by repository.

use super::{SkillEntry, SkillSourceRef, SkillToInstall, WorkspaceSkill, slug, text_order};
use std::{cmp::Reverse, collections::BTreeSet};

/// How long ago a skill may have changed to count as recently updated.
const RECENT_SECONDS: u64 = 30 * 86_400;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SkillOrder {
    #[default]
    Stars,
    Updated,
    Name,
}

/// What of the catalog to show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillFilter {
    pub order: SkillOrder,
    /// Only this repository, as `owner/name`.
    pub repo: Option<String>,
    /// Only those changed in the last thirty days.
    pub recent: bool,
    /// Not those the workspace has.
    pub hide_added: bool,
}

/// The lowercase words of a search; every one must match.
pub fn search_terms(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    lower.split_whitespace().map(str::to_owned).collect()
}

fn matches(terms: &[String], texts: &[&str]) -> bool {
    let text = texts.join(" ").to_lowercase();
    terms.iter().all(|term| text.contains(term.as_str()))
}

/// The skills of `index` that match `terms` and pass `filter`: those whose
/// name the search finds, then Cate's own, then in the filter's order. `now`
/// is in seconds since 1970.
pub fn search<'a>(
    index: &'a [SkillEntry],
    terms: &[String],
    filter: &SkillFilter,
    skills: &[WorkspaceSkill],
    now: u64,
) -> Vec<&'a SkillEntry> {
    let origins = skills.iter().filter_map(|skill| skill.origin.as_ref());
    let here: BTreeSet<_> = origins.map(|origin| origin.id.as_str()).collect();
    let since = iso(now.saturating_sub(RECENT_SECONDS));
    let query = terms.join(" ");
    let updated = |entry: &SkillEntry| entry.updated_at.clone().unwrap_or_default();
    let mut found: Vec<_> = index
        .iter()
        .filter(|entry| {
            let skill = &entry.skill;
            matches(
                terms,
                &[&skill.name, &skill.description, &skill.source.repo],
            ) && filter
                .repo
                .as_ref()
                .is_none_or(|repo| *repo == skill.source.repo)
                && (!filter.recent || updated(entry) >= since)
                && !(filter.hide_added && here.contains(skill.id.as_str()))
        })
        .collect();
    // 0 for the name itself, 1 for a name with the words in it, 2 for the rest.
    let rank = |entry: &SkillEntry| match entry.skill.name.to_lowercase() {
        name if name == query => 0,
        _ if matches(terms, &[&entry.skill.name]) => 1,
        _ => 2,
    };
    found.sort_by(|a, b| {
        let ordered = match filter.order {
            SkillOrder::Stars => b.stars.unwrap_or(0).cmp(&a.stars.unwrap_or(0)),
            SkillOrder::Updated => updated(b).cmp(&updated(a)),
            SkillOrder::Name => std::cmp::Ordering::Equal,
        };
        (rank(a), Reverse(a.first_party))
            .cmp(&(rank(b), Reverse(b.first_party)))
            .then(ordered)
            .then_with(|| text_order(&a.skill.source.repo, &b.skill.source.repo))
            .then_with(|| text_order(&a.skill.name, &b.skill.name))
    });
    found
}

/// Entries by their repository, in the order each first appears.
pub fn by_repo<'a>(
    entries: impl IntoIterator<Item = &'a SkillEntry>,
) -> Vec<(&'a str, Vec<&'a SkillEntry>)> {
    let mut groups: Vec<(&str, Vec<&SkillEntry>)> = Vec::new();
    for entry in entries {
        let repo = entry.skill.source.repo.as_str();
        match groups.iter_mut().find(|(known, _)| *known == repo) {
            Some((_, group)) => group.push(entry),
            None => groups.push((repo, vec![entry])),
        }
    }
    groups
}

/// What installing a placed skill again takes: where it came from, else the
/// one catalog skill of that name. Nothing when nobody knows.
pub fn skill_to_reinstall(
    name: &str,
    skill: Option<&WorkspaceSkill>,
    index: &[SkillEntry],
) -> Option<SkillToInstall> {
    if let Some(known) = skill.and_then(WorkspaceSkill::to_install) {
        return Some(known);
    }
    let mut named = index.iter().filter(|entry| slug(&entry.skill.name) == name);
    let entry = named.next()?;
    named.next().is_none().then(|| entry.skill.clone())
}

/// Where a skill's files are on GitHub.
pub fn source_url(source: &SkillSourceRef) -> String {
    let mut url = format!("https://github.com/{}", source.repo);
    if source.path.is_empty() && source.reference.is_empty() {
        return url;
    }
    let reference = match source.reference.as_str() {
        "" => "HEAD",
        reference => reference,
    };
    url.push_str("/tree");
    for part in std::iter::once(reference).chain(source.path.split('/')) {
        if !part.is_empty() {
            url.push('/');
            escape(part, &mut url);
        }
    }
    url
}

fn escape(part: &str, url: &mut String) {
    use std::fmt::Write;
    for byte in part.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            url.push(byte.into());
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
}

/// Seconds since 1970 as GitHub writes a time.
fn iso(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 0000-03-01, in eras of 400 years.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = era * 400 + year + u64::from(month <= 2);
    let (hour, minute, second) = (rest / 3600, rest % 3600 / 60, rest % 60);
    format!("{year:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{SkillOrigin, SkillState};

    const NOW: u64 = 1_790_000_000;

    fn entry(name: &str, repo: &str, stars: u64, updated: &str) -> SkillEntry {
        SkillEntry {
            skill: SkillToInstall {
                id: format!("{repo}/{name}"),
                name: name.into(),
                description: format!("About {name}"),
                source: SkillSourceRef {
                    repo: repo.into(),
                    reference: "main".into(),
                    path: format!("skills/{name}"),
                },
            },
            stars: Some(stars),
            updated_at: Some(updated.into()),
            first_party: repo == "cate/own",
        }
    }

    fn index() -> Vec<SkillEntry> {
        vec![
            entry("zip", "a/tools", 5, "2026-09-20T00:00:00Z"),
            entry("pdf", "b/office", 9, "2025-01-01T00:00:00Z"),
            entry("pdf merge", "a/tools", 5, "2026-09-20T00:00:00Z"),
            entry("theme", "cate/own", 0, "2020-01-01T00:00:00Z"),
        ]
    }

    fn names(terms: &str, filter: SkillFilter, skills: &[WorkspaceSkill]) -> Vec<String> {
        let index = index();
        search(&index, &search_terms(terms), &filter, skills, NOW)
            .into_iter()
            .map(|entry| entry.skill.name.clone())
            .collect()
    }

    fn here(name: &str, origin: Option<&SkillEntry>) -> WorkspaceSkill {
        WorkspaceSkill {
            name: name.into(),
            title: name.into(),
            description: String::new(),
            state: SkillState::Missing,
            path: String::new(),
            origin: origin.map(|entry| SkillOrigin {
                id: entry.skill.id.clone(),
                source: entry.skill.source.clone(),
            }),
        }
    }

    #[test]
    fn the_catalog_is_ordered_searched_and_filtered() {
        let by = |order| SkillFilter {
            order,
            ..Default::default()
        };
        assert_eq!(
            names("", by(SkillOrder::Stars), &[]),
            ["theme", "pdf", "pdf merge", "zip"],
            "Cate's own come first"
        );
        assert_eq!(
            names("", by(SkillOrder::Updated), &[]),
            ["theme", "pdf merge", "zip", "pdf"]
        );
        assert_eq!(
            names("", by(SkillOrder::Name), &[]),
            ["theme", "pdf merge", "zip", "pdf"],
            "by repository, then by name"
        );
        assert_eq!(
            names("PDF", by(SkillOrder::Updated), &[]),
            ["pdf", "pdf merge"]
        );
        assert_eq!(names("office about", by(SkillOrder::Stars), &[]), ["pdf"]);
        assert_eq!(names("pdf nothing", by(SkillOrder::Stars), &[]).len(), 0);
        let filter = SkillFilter {
            repo: Some("a/tools".into()),
            recent: true,
            hide_added: true,
            ..Default::default()
        };
        assert_eq!(names("", filter.clone(), &[]), ["pdf merge", "zip"]);
        let index = index();
        assert_eq!(
            names("", filter, &[here("zip", Some(&index[0]))]),
            ["pdf merge"]
        );
    }

    #[test]
    fn repositories_group_in_the_order_they_appear() {
        let index = index();
        let groups = by_repo(&index);
        let shown: Vec<_> = groups
            .iter()
            .map(|(repo, skills)| (*repo, skills.len()))
            .collect();
        assert_eq!(shown, [("a/tools", 2), ("b/office", 1), ("cate/own", 1)]);
    }

    #[test]
    fn a_missing_skill_is_found_by_its_source_or_its_only_name() {
        let mut index = index();
        let known = here("zip", Some(&index[1]));
        let again = skill_to_reinstall("zip", Some(&known), &index).unwrap();
        assert_eq!(again.source, index[1].skill.source);
        let unknown = here("pdf-merge", None);
        let again = skill_to_reinstall("pdf-merge", Some(&unknown), &index).unwrap();
        assert_eq!(again.id, "a/tools/pdf merge");
        assert_eq!(skill_to_reinstall("gone", None, &index), None);
        index.push(entry("zip", "c/other", 1, ""));
        assert_eq!(skill_to_reinstall("zip", None, &index), None, "two have it");
    }

    #[test]
    fn a_source_has_its_address() {
        let url = |repo: &str, reference: &str, path: &str| {
            source_url(&SkillSourceRef {
                repo: repo.into(),
                reference: reference.into(),
                path: path.into(),
            })
        };
        assert_eq!(url("o/r", "", ""), "https://github.com/o/r");
        assert_eq!(url("o/r", "", "a"), "https://github.com/o/r/tree/HEAD/a");
        assert_eq!(
            url("o/r", "feat/x", "a b/c"),
            "https://github.com/o/r/tree/feat%2Fx/a%20b/c"
        );
    }

    #[test]
    fn a_time_reads_as_github_writes_it() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_827_696), "2000-02-29T12:34:56Z");
        assert_eq!(iso(NOW), "2026-09-21T14:13:20Z");
    }
}
