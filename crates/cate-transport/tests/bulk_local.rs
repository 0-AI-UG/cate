#![cfg(unix)]
use cate_protocol::{BULK_CHUNK_BYTES, BulkDescriptor};
use cate_test_support::TestRun;
use cate_transport::{BulkTransferLimits, LocalListener, connect_local, receive_bulk, send_bulk};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    future::pending,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    time::Duration,
};

#[test]
fn private_native_socket_transfers_a_multi_window_file_to_verified_staging() {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let data: Vec<_> = (0..BULK_CHUNK_BYTES * 40 + 37)
                    .map(|index| (index % 251) as u8)
                    .collect();
                let source_path = fixture.root().join("source.bin");
                let stage_path = fixture.root().join("staging.bin");
                let mut source_file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&source_path)
                    .unwrap();
                std::io::Write::write_all(&mut source_file, &data).unwrap();
                source_file.sync_all().unwrap();
                drop(source_file);
                let source = tokio::fs::File::from_std(
                    OpenOptions::new().read(true).open(source_path).unwrap(),
                );
                let staging = tokio::fs::File::from_std(
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&stage_path)
                        .unwrap(),
                );
                let descriptor = BulkDescriptor {
                    id: 19,
                    length: data.len() as u64,
                    sha256: Sha256::digest(&data).into(),
                };
                let policy = BulkTransferLimits {
                    max_bytes: 4 * 1024 * 1024,
                    idle_timeout: Duration::from_secs(5),
                };
                let listener = LocalListener::bind(&fixture.root().join("bulk.sock")).unwrap();
                let receiving_descriptor = descriptor.clone();
                let receiving = tokio::spawn(async move {
                    // The fixture explicitly assigns this isolated OS-user-verified
                    // resource channel. Device tickets/routing are not tested here.
                    let stream = listener.accept().await.unwrap();
                    let staging =
                        receive_bulk(stream, staging, receiving_descriptor, policy, pending())
                            .await
                            .unwrap();
                    // Transport flush does not promise durable resource publication.
                    staging.sync_all().await.unwrap();
                });
                let stream = connect_local(&fixture.root().join("bulk.sock"))
                    .await
                    .unwrap();
                assert_eq!(
                    send_bulk(stream, source, descriptor, policy, pending())
                        .await
                        .unwrap(),
                    data.len() as u64
                );
                receiving.await.unwrap();
                assert_eq!(fs::read(&stage_path).unwrap(), data);
                assert_eq!(
                    fs::metadata(&stage_path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            })
            .await
            .expect("native bulk transfer deadline");
        });
}

#[test]
fn sender_completion_observes_synced_owner_publication_over_a_real_socket() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), async {
                let fixture = TestRun::new().unwrap();
                let staging_path = fixture.root().join("incoming.bin");
                let published_path = fixture.root().join("published.bin");
                let staging = tokio::fs::File::from_std(
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&staging_path)
                        .unwrap(),
                );
                let data: Vec<_> = (0..300_031).map(|i| (i % 251) as u8).collect();
                let descriptor = BulkDescriptor {
                    id: 23,
                    length: data.len() as u64,
                    sha256: Sha256::digest(&data).into(),
                };
                let policy = BulkTransferLimits {
                    max_bytes: 1024 * 1024,
                    idle_timeout: Duration::from_secs(5),
                };
                let socket = fixture.root().join("commit.sock");
                let listener = LocalListener::bind(&socket).unwrap();
                let destination = published_path.clone();
                let stage = staging_path.clone();
                let parent = fixture.root().to_owned();
                let incoming = descriptor.clone();
                let receiving = tokio::spawn(async move {
                    let stream = listener.accept().await.unwrap();
                    // This isolated fixture assigns the OS-user-verified stream;
                    // application upload tickets/admission are not exercised.
                    cate_transport::receive_bulk_and_commit(
                        stream,
                        staging,
                        incoming,
                        policy,
                        move |file| async move {
                            file.sync_all().await?;
                            drop(file);
                            tokio::fs::rename(stage, destination).await?;
                            tokio::fs::File::open(parent).await?.sync_all().await
                        },
                        pending(),
                    )
                    .await
                });
                let stream = connect_local(&socket).await.unwrap();
                assert_eq!(
                    send_bulk(stream, data.as_slice(), descriptor, policy, pending())
                        .await
                        .unwrap(),
                    data.len() as u64
                );
                // Check before joining the receiver: sender success already
                // promises the callback's file and directory sync completed.
                assert_eq!(fs::read(&published_path).unwrap(), data);
                assert!(!staging_path.exists());
                assert_eq!(
                    fs::metadata(&published_path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                receiving.await.unwrap().unwrap();
            })
            .await
            .expect("native commit deadline");
        });
}
