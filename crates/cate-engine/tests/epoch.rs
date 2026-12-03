use cate_engine::{EpochSource, OsEpochSource};

#[test]
fn native_epoch_source_returns_distinct_128_bit_hex_identifiers() {
    let first = OsEpochSource.fresh_epoch().expect("OS entropy");
    let second = OsEpochSource.fresh_epoch().expect("OS entropy");
    for epoch in [&first, &second] {
        assert_eq!(epoch.as_str().len(), 32);
        assert!(
            epoch
                .as_str()
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
    }
    assert_ne!(first, second);
}

#[cfg(unix)]
#[test]
fn epoch_source_failure_does_not_create_runtime_data_or_bind_an_endpoint() {
    use cate_engine::EngineConfig;
    use cate_model::EpochId;
    use cate_test_support::TestRun;
    use std::{fs, io};
    struct Unavailable;
    impl EpochSource for Unavailable {
        fn fresh_epoch(&self) -> io::Result<EpochId> {
            Err(io::Error::other("fixture entropy unavailable"))
        }
    }
    let fixture = TestRun::new().unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let data = fixture.root().join("data");
    let config = EngineConfig::new(&workspace, &data).unwrap();
    assert!(
        matches!(config.acquire_local_endpoint_with_epochs(&Unavailable), Err(error) if error.to_string() == "fixture entropy unavailable")
    );
    assert!(!data.exists());
    assert!(fs::read_dir(workspace).unwrap().next().is_none());
}
