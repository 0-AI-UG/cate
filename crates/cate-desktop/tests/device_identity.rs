#![cfg(unix)]
use cate_desktop::{DeviceIdentity, DeviceIdentityError};
use cate_foundation::{
    FileLockMode, PrivateFileLock, device_id, prepare_private_directory, verify_signature,
};
use cate_test_support::TestRun;
use std::{
    future::Future,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(test);
}
#[test]
fn native_identity_creation_is_private_durable_stable_and_usable_after_reload() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let directory = fixture.root().join("identity");
        let first = DeviceIdentity::open(directory.clone()).await.unwrap();
        let public = *first.public_key();
        let id = first.client_id().clone();
        assert_eq!(id.as_str(), device_id(&public));
        assert_eq!(
            std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let file = directory.join("identity.json");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let original = std::fs::read(&file).unwrap();
        let declaration = first
            .declaration("device fixture".into(), vec!["canvas".into()])
            .unwrap();
        assert!(declaration.valid());
        assert_eq!(declaration.public_key, public);
        assert!(first.declaration("\n".into(), vec![]).is_err());
        drop(first);
        let reloaded = DeviceIdentity::open(directory.clone()).await.unwrap();
        assert_eq!(reloaded.client_id(), &id);
        assert_eq!(reloaded.public_key(), &public);
        verify_signature(
            &public,
            b"proof after reload",
            &reloaded.sign(b"proof after reload").unwrap(),
        )
        .unwrap();
        assert!(
            std::fs::read(&file).unwrap() == original,
            "read-only reload must preserve key evidence"
        );
        let debug = format!("{reloaded:?}");
        assert!(!debug.contains("pkcs8") && !debug.contains("SigningKey"));
        let lease = PrivateFileLock::try_existing(
            &directory.join("identity.lock"),
            FileLockMode::Exclusive,
        )
        .unwrap();
        assert!(!lease.was_created());
        assert!(
            matches!(DeviceIdentity::open(directory.clone()).await, Err(DeviceIdentityError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        drop(lease);
        std::fs::remove_file(&file).unwrap();
        assert!(matches!(
            DeviceIdentity::open(directory).await,
            Err(DeviceIdentityError::MissingKey)
        ));
        assert!(
            !file.exists(),
            "missing established state must not rotate an identity"
        );
    });
}
#[test]
fn invalid_identity_evidence_never_gets_quarantined_or_replaced() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let original_dir = fixture.root().join("original");
        let identity = DeviceIdentity::open(original_dir.clone()).await.unwrap();
        drop(identity);
        let original = std::fs::read(original_dir.join("identity.json")).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&original).unwrap();
        let mut cases = vec![b"{broken".to_vec(), b"{}".to_vec()];
        let mut wrong = value.clone();
        wrong["format"] = 2.into();
        cases.push(serde_json::to_vec(&wrong).unwrap());
        let mut wrong = value.clone();
        wrong["public_key"][20] = (value["public_key"][20].as_u64().unwrap() ^ 1).into();
        cases.push(serde_json::to_vec(&wrong).unwrap());
        let mut wrong = value.clone();
        wrong["pkcs8"] = serde_json::json!([0, 1, 2]);
        cases.push(serde_json::to_vec(&wrong).unwrap());
        for (index, bytes) in cases.into_iter().enumerate() {
            let directory = fixture.root().join(index.to_string());
            prepare_private_directory(&directory).unwrap();
            let file = directory.join("identity.json");
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&file)
                .unwrap()
                .write_all(&bytes)
                .unwrap();
            assert!(DeviceIdentity::open(directory.clone()).await.is_err());
            assert!(
                std::fs::read(&file).unwrap() == bytes,
                "invalid evidence must stay intact"
            );
            assert!(!std::fs::read_dir(directory).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("corrupt")
            }));
        }
        let unsafe_directory = fixture.root().join("unsafe");
        std::fs::create_dir(&unsafe_directory).unwrap();
        std::fs::set_permissions(&unsafe_directory, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(
            DeviceIdentity::open(unsafe_directory.clone())
                .await
                .is_err()
        );
        assert!(!unsafe_directory.join("identity.json").exists());
    });
}
