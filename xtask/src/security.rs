use crate::{Result, cargo, host, root, run};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseTargets {
    desktop_targets: Vec<String>,
    engine_targets: Vec<String>,
    mobile_targets: Vec<String>,
}

fn targets(bytes: &[u8], host: String, selected: Option<&str>) -> Result<BTreeSet<String>> {
    let release: ReleaseTargets = serde_json::from_slice(bytes)?;
    let mut targets = BTreeSet::new();
    for group in [
        release.desktop_targets,
        release.engine_targets,
        release.mobile_targets,
    ] {
        if group.is_empty() {
            return Err("release target groups must not be empty".into());
        }
        targets.extend(group);
    }
    targets.insert(host);
    if let Some(selected) = selected {
        targets.insert(selected.to_owned());
    }
    if targets.iter().any(|target| {
        target.is_empty()
            || target.starts_with('-')
            || !target
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    }) {
        return Err("release targets must be Rust target triples".into());
    }
    Ok(targets)
}

pub(crate) fn check(selected: Option<&str>) -> Result {
    let targets = targets(
        &std::fs::read(root().join("config/release.json"))?,
        host()?,
        selected,
    )?;
    run(cargo().args([
        "deny",
        "--frozen",
        "--features",
        crate::building::NATIVE_UI,
        "check",
        "advisories",
        "sources",
    ]))?;
    for target in targets {
        run(cargo().args([
            "deny",
            "--target",
            &target,
            "--frozen",
            "--features",
            crate::building::NATIVE_UI,
            "check",
            "bans",
            "licenses",
        ]))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_security_covers_all_groups_host_and_selected_target() {
        let bytes = br#"{"desktop_targets":["a-b-c"],"engine_targets":["a-b-c","d-e-f"],"mobile_targets":["g-h-i"]}"#;
        assert_eq!(
            targets(bytes, "j-k-l".into(), Some("m-n-o")).unwrap(),
            ["a-b-c", "d-e-f", "g-h-i", "j-k-l", "m-n-o"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
        assert!(
            targets(
                br#"{"desktop_targets":["a-b-c"],"engine_targets":[],"mobile_targets":["g-h-i"]}"#,
                "j-k-l".into(),
                None
            )
            .is_err()
        );
        assert!(
            targets(
                br#"{"desktop_targets":["a-b-c"],"engine_targets":["d-e-f"]}"#,
                "j-k-l".into(),
                None
            )
            .is_err()
        );
        assert!(targets(bytes, "j-k-l".into(), Some("--all-features")).is_err());
    }
}
