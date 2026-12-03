use cate_protocol::{
    ENGINE_ARTIFACT, EngineMetadataError as E, VersionInfo, verify_engine_metadata,
};

fn expected() -> VersionInfo {
    let mut version = VersionInfo::default();
    version.build.as_mut().unwrap().id = Some("release-build".into());
    version
}
fn output(version: &VersionInfo) -> Vec<u8> {
    let mut value = serde_json::to_value(version).unwrap();
    value["artifact"] = ENGINE_ARTIFACT.into();
    serde_json::to_vec(&value).unwrap()
}
#[test]
fn selected_release_must_match_each_reported_identity_field() {
    let expected = expected();
    assert_eq!(
        verify_engine_metadata(&output(&expected), &expected).unwrap(),
        expected
    );
    for change in 0..5 {
        let mut wrong = expected.clone();
        match change {
            0 => wrong.product = "another-product".into(),
            1 => wrong.compatibility += 1,
            2 => wrong.protocol = "foreign".into(),
            3 => wrong.build.as_mut().unwrap().id = Some("another-build".into()),
            _ => wrong.build.as_mut().unwrap().target = "another-target".into(),
        }
        assert_eq!(
            verify_engine_metadata(&output(&wrong), &expected),
            Err(E::Mismatch)
        );
    }
}
#[test]
fn unbounded_malformed_unidentified_or_wrong_artifact_metadata_is_rejected() {
    let expected = expected();
    assert_eq!(
        verify_engine_metadata(&vec![b' '; 4097], &expected),
        Err(E::InvalidMetadata)
    );
    assert_eq!(
        verify_engine_metadata(b"{", &expected),
        Err(E::InvalidMetadata)
    );
    let mut wrong = serde_json::to_value(&expected).unwrap();
    assert_eq!(
        verify_engine_metadata(&serde_json::to_vec(&wrong).unwrap(), &expected),
        Err(E::WrongArtifact)
    );
    wrong["artifact"] = "cate".into();
    assert_eq!(
        verify_engine_metadata(&serde_json::to_vec(&wrong).unwrap(), &expected),
        Err(E::WrongArtifact)
    );
    let mut unknown = expected.clone();
    unknown.build = None;
    assert_eq!(
        verify_engine_metadata(&output(&unknown), &expected),
        Err(E::UnidentifiedBuild)
    );
    unknown = expected.clone();
    unknown.build.as_mut().unwrap().id = None;
    assert_eq!(
        verify_engine_metadata(&output(&unknown), &expected),
        Err(E::UnidentifiedBuild)
    );
    assert_eq!(
        verify_engine_metadata(&output(&expected), &unknown),
        Err(E::UnidentifiedBuild)
    );
    unknown = expected.clone();
    unknown.build.as_mut().unwrap().target = "x".repeat(129);
    assert_eq!(
        verify_engine_metadata(&output(&unknown), &expected),
        Err(E::InvalidMetadata)
    );
}

#[test]
fn duplicate_identity_fields_do_not_select_a_last_reported_build() {
    let expected = expected();
    let valid = String::from_utf8(output(&expected)).unwrap();
    for ambiguous in [
        valid.replace(
            "\"artifact\":",
            "\"artifact\":\"another-artifact\",\"artifact\":",
        ),
        valid.replace("\"id\":", "\"id\":\"another-build\",\"id\":"),
    ] {
        assert_ne!(ambiguous, valid);
        assert_eq!(
            verify_engine_metadata(ambiguous.as_bytes(), &expected),
            Err(E::InvalidMetadata)
        );
    }
}
