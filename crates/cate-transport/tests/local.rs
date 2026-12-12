#![cfg(unix)]

use cate_protocol::Message;
use cate_test_support::TestRun;
use cate_transport::{
    Frame, FrameReader, FrameWriter, LocalListener, NegotiatedConnection, connect_local,
    connect_or_launch_local,
};
use std::{
    fs,
    future::Future,
    io,
    os::unix::fs::{FileTypeExt, PermissionsExt, symlink},
    path::Path,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), test)
                .await
                .expect("local socket test deadline");
        });
}

fn fixture() -> TestRun {
    // macOS's default temporary directory exceeds sockaddr_un's path budget.
    TestRun::new_in(Path::new("/tmp")).unwrap()
}

#[test]
fn real_socket_carries_frames_and_releases_its_lock_on_drop() {
    run(async {
        let fixture = fixture();
        let path = fixture.root().join("runtime.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.file_type().is_socket());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        let expected = Frame::Control(Message::Cancel { id: 42 });
        let task = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (read, write) = stream.into_split();
            let mut reader = FrameReader::new(read);
            let mut writer = FrameWriter::new(write);
            let frame = reader.next_frame().await.unwrap().unwrap();
            writer.enqueue(&frame).unwrap();
            writer.flush().await.unwrap();
        });
        let stream = connect_local(&path).await.unwrap();
        let (read, write) = stream.into_split();
        let mut reader = FrameReader::new(read);
        let mut writer = FrameWriter::new(write);
        writer.enqueue(&expected).unwrap();
        writer.flush().await.unwrap();
        assert_eq!(reader.next_frame().await.unwrap(), Some(expected));
        assert_eq!(reader.next_frame().await.unwrap(), None);
        task.await.unwrap();
        assert!(!path.exists());
        let _next = LocalListener::bind(&path).unwrap();
    });
}

#[test]
fn opening_waits_for_an_exiting_runtime_and_then_reaches_its_successor() {
    run(async {
        let fixture = fixture();
        let path = fixture.root().join("rt.sock");
        let launched_marker = fixture.root().join("launched");
        let exiting = LocalListener::bind(&path).unwrap();

        let runtimes = async {
            for _ in 0..2 {
                drop(exiting.accept().await.unwrap());
                assert!(
                    !launched_marker.exists(),
                    "started beside the exiting runtime"
                );
            }
            drop(exiting);
            while !launched_marker.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let successor = LocalListener::bind(&path).unwrap();
            let probe = successor.accept().await.unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            let _probe = NegotiatedConnection::accept(
                probe,
                cate_protocol::VersionInfo::default(),
                deadline,
            )
            .await
            .unwrap();
            successor.accept().await.unwrap()
        };
        let mut command = std::process::Command::new("/usr/bin/touch");
        command.arg(&launched_marker);
        let mut launched = None;
        let (opened, _runtime) = tokio::join!(
            connect_or_launch_local(&path, &mut command, &mut launched),
            runtimes
        );
        opened.unwrap();
        assert!(launched.unwrap().wait().unwrap().success());
    });
}

#[test]
fn second_bind_never_replaces_an_active_listener() {
    run(async {
        let fixture = fixture();
        let path = fixture.root().join("runtime.sock");
        let listener = LocalListener::bind(&path).unwrap();
        assert!(
            matches!(LocalListener::bind(&path), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
        );
        let mut client = connect_local(&path).await.unwrap();
        let mut server = listener.accept().await.unwrap();
        client.write_all(b"live").await.unwrap();
        let mut bytes = [0; 4];
        server.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"live");
    });
}

#[test]
fn stale_socket_is_retained_until_runtime_can_verify_its_owner_exited() {
    run(async {
        let fixture = fixture();
        let path = fixture.root().join("runtime.sock");
        let stale = std::os::unix::net::UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        drop(stale);
        assert!(connect_local(&path).await.is_err());
        assert!(
            matches!(LocalListener::bind(&path), Err(error) if error.kind() == io::ErrorKind::AddrInUse)
        );
        assert!(fs::symlink_metadata(&path).unwrap().file_type().is_socket());
    });
}

#[test]
fn refuses_public_directories_and_does_not_modify_them() {
    run(async {
        let fixture = fixture();
        fs::set_permissions(fixture.root(), fs::Permissions::from_mode(0o755)).unwrap();
        let path = fixture.root().join("runtime.sock");
        assert!(
            matches!(LocalListener::bind(&path), Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
        );
        assert_eq!(
            connect_local(&path).await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!path.exists());
        assert_eq!(
            fs::metadata(fixture.root()).unwrap().permissions().mode() & 0o777,
            0o755
        );
    });
}

#[test]
fn refuses_files_symlinks_and_public_sockets_without_replacing_them() {
    run(async {
        let fixture = fixture();
        let path = fixture.root().join("runtime.sock");
        fs::write(&path, b"retain me").unwrap();
        assert!(LocalListener::bind(&path).is_err());
        assert_eq!(
            connect_local(&path).await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(&path).unwrap(), b"retain me");
        fs::remove_file(&path).unwrap();
        let target = fixture.root().join("target.sock");
        let _target = LocalListener::bind(&target).unwrap();
        symlink(&target, &path).unwrap();
        assert!(LocalListener::bind(&path).is_err());
        assert_eq!(
            connect_local(&path).await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fs::remove_file(&path).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        assert_eq!(
            connect_local(&path).await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    });
}

#[test]
fn dropping_listener_does_not_delete_a_replacement_endpoint() {
    run(async {
        let fixture = fixture();
        let path = fixture.root().join("runtime.sock");
        let old = LocalListener::bind(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let new = LocalListener::bind(&path).unwrap();
        drop(old);
        assert!(path.exists());
        let _client = connect_local(&path).await.unwrap();
        let _server = new.accept().await.unwrap();
        drop(new);
        assert!(!path.exists());
    });
}

#[test]
fn concurrent_binds_have_exactly_one_winner() {
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let fixture = fixture();
    let barrier = Arc::new(Barrier::new(2));
    let winners = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let path = fixture.root().join("runtime.sock");
            let barrier = barrier.clone();
            let winners = winners.clone();
            std::thread::spawn(move || {
                run(async {
                    barrier.wait();
                    let result = LocalListener::bind(&path);
                    // The successful listener is kept alive through both bind attempts.
                    barrier.wait();
                    match result {
                        Ok(_listener) => {
                            winners.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(error) => assert!(matches!(
                            error.kind(),
                            io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
                        )),
                    }
                })
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(winners.load(Ordering::Relaxed), 1);
}

#[test]
fn final_endpoint_is_never_visible_before_its_private_mode_is_set() {
    run(async {
        let fixture = fixture();
        let path = fixture.root().join("runtime.sock");
        for _ in 0..32 {
            let observed_path = path.clone();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let ready = barrier.clone();
            let observer = std::thread::spawn(move || {
                ready.wait();
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    if let Ok(metadata) = fs::symlink_metadata(&observed_path) {
                        return Some(metadata.permissions().mode() & 0o777);
                    }
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::yield_now();
                }
            });
            barrier.wait();
            let listener = LocalListener::bind(&path).unwrap();
            assert_eq!(observer.join().unwrap(), Some(0o600));
            drop(listener);
        }
    });
}

#[test]
fn socket_publication_preserves_colliding_staging_evidence() {
    run(async {
        let fixture = fixture();
        fs::write(fixture.root().join("0"), b"first evidence").unwrap();
        fs::write(fixture.root().join("1"), b"second evidence").unwrap();
        let path = fixture.root().join("runtime.sock");
        let listener = LocalListener::bind(&path).unwrap();
        assert_eq!(
            fs::read(fixture.root().join("0")).unwrap(),
            b"first evidence"
        );
        assert_eq!(
            fs::read(fixture.root().join("1")).unwrap(),
            b"second evidence"
        );
        assert!(!fixture.root().join("2").exists());
        let client = connect_local(&path).await.unwrap();
        let server = listener.accept().await.unwrap();
        drop((client, server, listener));
        assert!(!path.exists());
        for byte in b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ" {
            let evidence = fixture.root().join(char::from(*byte).to_string());
            if !evidence.exists() {
                fs::write(evidence, b"retained evidence").unwrap();
            }
        }
        assert!(matches!(
            LocalListener::bind(&path),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse
        ));
        assert!(!path.exists());
        for byte in b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ" {
            assert!(fixture.root().join(char::from(*byte).to_string()).is_file());
        }
    });
}

#[test]
fn publication_checks_the_final_native_address_limit_before_creating_staging() {
    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let directory = fixture.root().canonicalize().unwrap();
        let first_invalid = (1..=200)
            .find(|length| {
                std::os::unix::net::SocketAddr::from_pathname(directory.join("s".repeat(*length)))
                    .is_err()
            })
            .unwrap();
        assert!(first_invalid > 1);
        let invalid = directory.join("s".repeat(first_invalid));
        let error = LocalListener::bind(&invalid)
            .err()
            .expect("unconnectable final address must not publish");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        let valid = directory.join("s".repeat(first_invalid - 1));
        let listener = LocalListener::bind(&valid).unwrap();
        let (client, server) = tokio::join!(connect_local(&valid), listener.accept());
        drop(client.unwrap());
        drop(server.unwrap());
        drop(listener);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
    });
}
