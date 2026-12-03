use cate_protocol::{BuildInfo, Compatibility, VersionInfo};

#[test]
fn compatibility_uses_the_protocol_and_integer_version_not_product_release() {
    let local = VersionInfo::default();
    let mut peer = local.clone();
    peer.product = "999.0.0-dev".into();
    peer.build = Some(Box::new(BuildInfo {
        id: Some("another-build".into()),
        target: "another-target".into(),
    }));
    assert_eq!(
        local.compatibility_with(&peer),
        Some(Compatibility::Compatible)
    );
    peer.compatibility += 1;
    assert_eq!(
        local.compatibility_with(&peer),
        Some(Compatibility::RecoveryOnly)
    );
    peer.protocol = "legacy".into();
    assert_eq!(local.compatibility_with(&peer), None);
    assert_eq!(peer.compatibility_with(&peer), None);
}

#[test]
fn version_metadata_preserves_unknown_older_builds_and_roundtrips_compiled_identity() {
    let local = VersionInfo::default();
    let compiled = local.build.as_ref().unwrap();
    assert!(compiled.valid());
    assert!(!compiled.target.is_empty());
    let bytes = serde_json::to_vec(&local).unwrap();
    assert_eq!(
        serde_json::from_slice::<VersionInfo>(&bytes).unwrap(),
        local
    );
    let mut older = serde_json::to_value(&local).unwrap();
    older.as_object_mut().unwrap().remove("build");
    let older: VersionInfo = serde_json::from_value(older).unwrap();
    assert_eq!(older.build, None);
    assert_eq!(
        local.compatibility_with(&older),
        Some(Compatibility::Compatible)
    );
    let mut no_build = local.clone();
    no_build.build = None;
    assert_eq!(
        local.compatibility_with(&no_build),
        Some(Compatibility::Compatible)
    );
}

#[test]
fn build_metadata_rejects_unbounded_or_unsafe_identifiers() {
    let mut build = BuildInfo {
        id: None,
        target: "aarch64-apple-darwin".into(),
    };
    assert!(build.valid());
    for id in [
        "".into(),
        "../bad".into(),
        "white space".into(),
        "x".repeat(81),
    ] {
        build.id = Some(id);
        assert!(!build.valid());
    }
    build.id = Some("2.1.0+abc".into());
    assert!(build.valid());
    for target in ["".into(), "../target".into(), "x".repeat(129)] {
        build.target = target;
        assert!(!build.valid());
    }
}
