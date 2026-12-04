use cate_protocol::skill_rpc::SkillSourceSpec;

fn source(repo: &str) -> SkillSourceSpec {
    SkillSourceSpec {
        repo: repo.into(),
        reference: None,
        path: None,
    }
}

#[test]
fn skill_source_accepts_owner_repo_and_github_urls_with_suffixes() {
    for (input, expected) in [
        ("anthropics/skills", "anthropics/skills"),
        ("https://github.com/foo/bar.git", "foo/bar"),
        ("github.com/foo/bar/", "foo/bar"),
        (" HTTPS://WWW.GITHUB.COM/Cate/Fixture.git/ ", "cate/fixture"),
    ] {
        assert_eq!(source(input).normalized().unwrap().repo, expected);
    }
}

#[test]
fn skill_source_rejects_an_invalid_repository_before_registration() {
    for input in [
        "not-a-repo",
        "../skills",
        "foo/bar/extra",
        "https://outside.invalid/foo/bar",
        "https://github.com/foo/bar.git.git",
    ] {
        assert_eq!(source(input).normalized(), None, "repository {input:?}");
    }
}
