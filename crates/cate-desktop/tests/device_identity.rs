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
fn an_identity_whose_creation_was_cut_off_is_created_at_the_next_start() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let directory = fixture.root().join("identity");
        prepare_private_directory(&directory).unwrap();
        // A process killed after taking its lock leaves exactly this behind.
        drop(PrivateFileLock::try_acquire_for_setup(&directory.join("identity.lock")).unwrap());
        let file = directory.join("identity.json");
        assert!(!file.exists());
        let public = *DeviceIdentity::open(directory.clone())
            .await
            .unwrap()
            .public_key();
        let stored = std::fs::read(&file).unwrap();

        // Killed after the identity was stored: it stays, and is guarded again.
        std::fs::write(directory.join("identity.lock"), b"setup\n").unwrap();
        assert_eq!(
            DeviceIdentity::open(directory.clone())
                .await
                .unwrap()
                .public_key(),
            &public
        );
        assert!(std::fs::read(&file).unwrap() == stored);
        std::fs::remove_file(&file).unwrap();
        assert!(matches!(
            DeviceIdentity::open(directory).await,
            Err(DeviceIdentityError::MissingKey)
        ));
        assert!(!file.exists());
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

#[test]
fn desktop_startup_reuses_the_installations_native_identity_without_rewriting_it() {
    use cate_desktop::{DesktopDevice, DesktopDeviceConfig};
    use cate_foundation::{SigningKey, paths::DataPaths};
    use std::{fs, os::unix::fs::MetadataExt, time::Duration};

    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let engines = fixture.root().join("engines");
        prepare_private_directory(&engines).unwrap();
        let (signer, _) = SigningKey::generate().unwrap();
        let config = |root| DesktopDeviceConfig {
            data_root: root,
            engine_root: engines.clone(),
            release_key: *signer.public_key(),
            client_name: "Private desktop installation fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        };

        let primary = fixture.root().join("primary");
        let primary_paths = DataPaths::new(&primary).unwrap();
        let record = primary_paths.device.join("identity.json");
        assert!(!record.exists());

        let mut first = DesktopDevice::open(config(primary.clone())).await.unwrap();
        let identity = first.workspaces().identity();
        let original_id = identity.client_id().clone();
        assert_eq!(original_id.as_str(), device_id(identity.public_key()));
        let original_bytes = fs::read(&record).unwrap();
        let original_inode = fs::metadata(&record).unwrap().ino();
        assert!(first.finish_exit().await.unwrap().is_empty());
        drop(first);

        let mut reopened = DesktopDevice::open(config(primary)).await.unwrap();
        assert_eq!(reopened.workspaces().identity().client_id(), &original_id);
        assert!(fs::read(&record).unwrap() == original_bytes);
        assert_eq!(fs::metadata(&record).unwrap().ino(), original_inode);
        assert!(reopened.finish_exit().await.unwrap().is_empty());
        drop(reopened);

        let other = fixture.root().join("other");
        let other_record = DataPaths::new(&other).unwrap().device.join("identity.json");
        assert!(!other_record.exists());
        let mut separate = DesktopDevice::open(config(other)).await.unwrap();
        assert_ne!(separate.workspaces().identity().client_id(), &original_id);
        assert!(other_record.is_file());
        assert_eq!(fs::metadata(&record).unwrap().ino(), original_inode);
        assert!(separate.finish_exit().await.unwrap().is_empty());
    });
}
