use cate_model::EpochId;
use cate_protocol::VersionInfo;
use std::cmp::Ordering;

/// Automatic replacement requires a strictly older compatible release.
pub fn runtime_release_is_older(current: &VersionInfo, target: &VersionInfo) -> bool {
    current.compatibility_with(target) == Some(cate_protocol::Compatibility::Compatible)
        && compare_releases(&current.product, &target.product) == Some(Ordering::Less)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeUpdateOrder {
    Current,
    Replace,
    NewerRuntime,
    Unknown,
}

/// An incompatible newer runtime needs a newer application. Idle repair can
/// advance a lower wire version with an equal or older product release.
pub fn runtime_repair_order(current: &VersionInfo, target: &VersionInfo) -> RuntimeUpdateOrder {
    use RuntimeUpdateOrder::*;
    if current.compatibility_with(target) != Some(cate_protocol::Compatibility::RecoveryOnly) {
        return Unknown;
    }
    if current.compatibility > target.compatibility {
        return NewerRuntime;
    }
    match compare_releases(&current.product, &target.product) {
        Some(Ordering::Greater) => NewerRuntime,
        Some(Ordering::Less | Ordering::Equal) => Replace,
        None => Unknown,
    }
}

/// Compare known releases by SemVer precedence. An explicit same-release build change
/// is allowed even when the opaque build identifiers have no ordering.
pub fn runtime_update_order(current: &VersionInfo, requested: &VersionInfo) -> RuntimeUpdateOrder {
    use RuntimeUpdateOrder::*;
    if current == requested {
        return Current;
    }
    if current.product == requested.product {
        return Replace;
    }
    match compare_releases(&current.product, &requested.product) {
        Some(Ordering::Greater) => NewerRuntime,
        Some(Ordering::Less | Ordering::Equal) => Replace,
        None => Unknown,
    }
}

/// A disconnect is inconclusive. Require both the selected artifact and a new
/// runtime epoch before reporting replacement.
pub fn runtime_update_confirmed(
    previous: &EpochId,
    observed: &EpochId,
    requested: &VersionInfo,
    actual: &VersionInfo,
) -> bool {
    observed != previous
        && actual == requested
        && requested
            .build
            .as_ref()
            .is_some_and(|build| build.id.is_some())
}

/// The one beta of the Rust line that was published before the line got its
/// own numbers. Every other release is newer than it, so that data it wrote
/// moves on to the engine of the installed app.
const WITHDRAWN: &str = "3.0.0-beta.1";

fn compare_releases(current: &str, target: &str) -> Option<Ordering> {
    let withdrawn = (current == WITHDRAWN, target == WITHDRAWN);
    let (current, current_pre) = parse_release(current)?;
    let (target, target_pre) = parse_release(target)?;
    if withdrawn.0 != withdrawn.1 {
        return Some(withdrawn.1.cmp(&withdrawn.0));
    }
    Some(
        current
            .cmp(&target)
            .then_with(|| match (current_pre, target_pre) {
                (Some(current), Some(target)) => {
                    let current_parts = current.split('.');
                    let target_parts = target.split('.');
                    for (current, target) in current_parts.zip(target_parts) {
                        let order = match (numeric(current), numeric(target)) {
                            (true, true) => {
                                current.len().cmp(&target.len()).then(current.cmp(target))
                            }
                            (true, false) => Ordering::Less,
                            (false, true) => Ordering::Greater,
                            (false, false) => current.cmp(target),
                        };
                        if order != Ordering::Equal {
                            return order;
                        }
                    }
                    current.split('.').count().cmp(&target.split('.').count())
                }
                _ => target_pre.is_some().cmp(&current_pre.is_some()),
            }),
    )
}

fn numeric(part: &str) -> bool {
    part.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_identifiers(text: &str, prerelease: bool) -> bool {
    text.split('.').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !(prerelease && part.len() > 1 && part.starts_with('0') && numeric(part))
    })
}

fn parse_release(version: &str) -> Option<([u64; 3], Option<&str>)> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let version = match version.split_once('+') {
        Some((core, build)) if valid_identifiers(build, false) => core,
        Some(_) => return None,
        None => version,
    };
    let (core, prerelease) = match version.split_once('-') {
        Some((core, pre)) if valid_identifiers(pre, true) => (core, Some(pre)),
        Some(_) => return None,
        None => (version, None),
    };
    let mut parts = core.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next()?;
        if !numeric(part) || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some((numbers, prerelease))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::BuildInfo;

    #[test]
    fn replacement_requires_ordered_releases_and_new_epoch_with_exact_build() {
        let old = VersionInfo {
            product: "2.9.0".into(),
            build: Some(Box::new(BuildInfo {
                id: Some("old".into()),
                target: "host".into(),
            })),
            ..VersionInfo::default()
        };
        let mut next = old.clone();
        next.product = "2.10.0".into();
        next.build.as_mut().unwrap().id = Some("next".into());
        assert_eq!(
            runtime_update_order(&old, &next),
            RuntimeUpdateOrder::Replace
        );
        assert!(runtime_release_is_older(&old, &next));
        assert!(!runtime_release_is_older(&next, &old));
        let mut rebuild = next.clone();
        rebuild.build.as_mut().unwrap().id = Some("rebuild".into());
        assert_eq!(
            runtime_update_order(&next, &rebuild),
            RuntimeUpdateOrder::Replace
        );
        assert!(!runtime_release_is_older(&next, &rebuild));
        let mut incompatible = next.clone();
        incompatible.compatibility += 1;
        assert!(!runtime_release_is_older(&old, &incompatible));
        assert_eq!(
            runtime_update_order(&next, &old),
            RuntimeUpdateOrder::NewerRuntime
        );
        assert_eq!(
            runtime_update_order(&next, &next),
            RuntimeUpdateOrder::Current
        );
        let first = EpochId::new("first").unwrap();
        let second = EpochId::new("second").unwrap();
        assert!(!runtime_update_confirmed(&first, &first, &next, &next));
        assert!(!runtime_update_confirmed(&first, &second, &next, &old));
        assert!(runtime_update_confirmed(&first, &second, &next, &next));
        next.product = "2.10.0-beta.01".into();
        assert_eq!(
            runtime_update_order(&old, &next),
            RuntimeUpdateOrder::Unknown
        );
    }

    #[test]
    fn automatic_release_order_respects_prereleases_and_ignores_build_metadata() {
        let release = |product: &str| VersionInfo {
            product: product.into(),
            ..VersionInfo::default()
        };
        let versions = [
            "v2.1.0-10",
            "2.1.0-beta.2",
            "2.1.0-beta.10",
            "2.1.0-beta.10.2",
            "2.1.0+release",
        ];
        for pair in versions.windows(2) {
            assert!(runtime_release_is_older(
                &release(pair[0]),
                &release(pair[1])
            ));
            assert!(!runtime_release_is_older(
                &release(pair[1]),
                &release(pair[0])
            ));
        }
        assert!(!runtime_release_is_older(
            &release("2.1.0+old"),
            &release("2.1.0+new")
        ));
        assert!(!runtime_release_is_older(
            &release("1.1.0-rc.01"),
            &release("2.1.0")
        ));
    }

    #[test]
    fn release_precedence_preserves_legacy_version_ordering() {
        use Ordering::{Equal, Greater, Less};

        for (left, right, expected) in [
            ("1.2.1", "1.2.0", Greater),
            ("1.2.0", "1.2.1", Less),
            ("2.0.0", "1.9.9", Greater),
            ("1.2.0", "1.2.0", Equal),
            ("v1.3.0", "1.2.0", Greater),
            ("v1.2.0", "v1.2.0", Equal),
            ("1.2.0-beta.1", "1.2.0", Less),
            ("1.2.0", "1.2.0-beta.1", Greater),
            ("1.2.0", "1.2.0-beta.3", Greater),
            ("1.2.0-beta.2", "1.2.0-beta.1", Greater),
            ("1.2.0-beta.10", "1.2.0-beta.2", Greater),
            ("1.2.0-beta.1", "1.2.0-beta.1", Equal),
        ] {
            assert_eq!(
                compare_releases(left, right),
                Some(expected),
                "{left} vs {right}"
            );
        }
        let mut channel = [
            "1.2.0",
            "1.2.0-beta.1",
            "1.2.1",
            "1.2.0-beta.10",
            "1.2.0-beta.2",
        ];
        channel.sort_by(|left, right| compare_releases(left, right).unwrap());
        assert_eq!(
            channel,
            [
                "1.2.0-beta.1",
                "1.2.0-beta.2",
                "1.2.0-beta.10",
                "1.2.0",
                "1.2.1",
            ],
        );
    }

    #[test]
    fn the_withdrawn_first_beta_is_older_than_every_release_of_the_rust_line() {
        let release = |product: &str| VersionInfo {
            product: product.into(),
            ..VersionInfo::default()
        };
        let (withdrawn, first) = (release("3.0.0-beta.1"), release("0.0.1-beta.1"));
        assert!(runtime_release_is_older(&withdrawn, &first));
        assert!(!runtime_release_is_older(&first, &withdrawn));
        assert_eq!(
            runtime_update_order(&withdrawn, &first),
            RuntimeUpdateOrder::Replace
        );
        assert_eq!(
            runtime_update_order(&first, &withdrawn),
            RuntimeUpdateOrder::NewerRuntime
        );
        let mut peer = withdrawn.clone();
        peer.compatibility -= 1;
        assert_eq!(
            runtime_repair_order(&peer, &first),
            RuntimeUpdateOrder::Replace
        );
    }

    #[test]
    fn repair_advances_old_wire_versions_and_leaves_newer_runtimes_intact() {
        let target = VersionInfo::default();
        let mut peer = target.clone();
        peer.compatibility -= 1;
        assert_eq!(
            runtime_repair_order(&peer, &target),
            RuntimeUpdateOrder::Replace
        );
        peer.product = "invalid".into();
        assert_eq!(
            runtime_repair_order(&peer, &target),
            RuntimeUpdateOrder::Unknown
        );
        peer.product = "999.0.0".into();
        assert_eq!(
            runtime_repair_order(&peer, &target),
            RuntimeUpdateOrder::NewerRuntime
        );
        peer.product = target.product.clone();
        peer.compatibility = target.compatibility + 1;
        assert_eq!(
            runtime_repair_order(&peer, &target),
            RuntimeUpdateOrder::NewerRuntime
        );
        assert_eq!(
            runtime_repair_order(&target, &target),
            RuntimeUpdateOrder::Unknown
        );
    }
}
