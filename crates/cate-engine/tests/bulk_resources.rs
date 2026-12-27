#![cfg(unix)]
use cate_engine::{
    BulkResourceError as Error, BulkTicketSource, EngineConfig, LocalClient, RuntimeEndpoint,
    VersionService,
};
use cate_protocol::{ClientDeclaration, VersionInfo};
use cate_test_support::TestRun;
use cate_transport::{
    BulkChannel, BulkTransferLimits, FrameReader, FrameWriter, NegotiatedConnection, connect_local,
    receive_bulk,
};
use sha2::Digest;
use std::{
    fs,
    future::{Future, pending},
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::DuplexStream,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, timeout},
};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), test).await.unwrap();
        });
}
struct Fixture {
    _run: TestRun,
    config: EngineConfig,
    endpoint: Arc<RuntimeEndpoint>,
    proofs: mpsc::Receiver<LocalClient>,
    stop: oneshot::Sender<()>,
    server: JoinHandle<io::Result<cate_engine::LocalServeReport>>,
}
impl Fixture {
    async fn new() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let registry = endpoint.clone().open_local_devices().await.unwrap();
        let (proofs, receive) = mpsc::channel(8);
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(endpoint.clone().serve_local_devices(
            registry,
            move |client| {
                if let Some(client) = client {
                    proofs.try_send(client).unwrap();
                }
                Arc::new(VersionService)
            },
            async {
                let _ = stopped.await;
            },
        ));
        Self {
            _run: fixture,
            config,
            endpoint,
            proofs: receive,
            stop,
            server,
        }
    }
    async fn client(
        &mut self,
        key: u8,
    ) -> (LocalClient, NegotiatedConnection<tokio::net::UnixStream>) {
        let stream = connect_local(&self.config.runtime.socket()).await.unwrap();
        let connection = NegotiatedConnection::connect_client(
            stream,
            VersionInfo::default(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![key],
                name: format!("fixture-{key}"),
                features: vec![],
            },
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap();
        (self.proofs.recv().await.unwrap(), connection)
    }
    async fn stop(self) {
        self.stop.send(()).unwrap();
        self.server.await.unwrap().unwrap();
        assert_eq!(
            Arc::strong_count(&self.endpoint),
            1,
            "resource owners/readers must be released before fixture cleanup"
        );
        let socket = self.endpoint.paths().socket();
        drop(self.endpoint);
        assert!(!socket.exists());
    }
}
fn policy() -> BulkTransferLimits {
    BulkTransferLimits {
        max_bytes: 20 * 1024 * 1024,
        idle_timeout: Duration::from_secs(5),
    }
}
fn channel(
    stream: DuplexStream,
) -> BulkChannel<tokio::io::ReadHalf<DuplexStream>, tokio::io::WriteHalf<DuplexStream>> {
    let (read, write) = tokio::io::split(stream);
    BulkChannel::from_parts(FrameReader::new(read), FrameWriter::new(write)).unwrap()
}

#[test]
fn admitted_device_claims_are_bound_to_resource_descriptor_device_and_runtime() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let (other, _other_control) = fixture.client(2).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        assert!(fixture.endpoint.clone().open_bulk_resources().is_err());
        let session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        let handle = publisher.publish(b"immutable bytes".to_vec()).unwrap();
        assert!(matches!(
            manager.claim(&other, &handle),
            Err(Error::Unauthorized)
        ));
        let mut altered = handle.clone();
        altered.descriptor.length += 1;
        assert!(matches!(
            manager.claim(&client, &altered),
            Err(Error::Unavailable)
        ));
        let read = manager.claim(&client, &handle).unwrap();
        assert!(matches!(manager.claim(&client, &handle), Err(Error::Busy)));
        let (source, sink) = tokio::io::duplex(7);
        let receiving = tokio::spawn(receive_bulk(
            sink,
            Vec::new(),
            handle.descriptor.clone(),
            policy(),
            pending(),
        ));
        read.send(channel(source), policy(), pending())
            .await
            .unwrap();
        assert_eq!(receiving.await.unwrap().unwrap(), b"immutable bytes");
        drop(manager.claim(&client, &handle).unwrap());
        let other_fixture = Fixture::new().await;
        let foreign = other_fixture
            .endpoint
            .clone()
            .open_bulk_resources()
            .unwrap();
        assert!(matches!(foreign.session(&client), Err(Error::Unauthorized)));
        assert!(matches!(
            foreign.claim(&client, &handle),
            Err(Error::Unauthorized)
        ));
        assert!(publisher.release(&handle).unwrap());
        assert!(!publisher.release(&handle).unwrap());
        assert!(matches!(
            manager.claim(&client, &handle),
            Err(Error::Unavailable)
        ));
        assert_eq!(manager.usage().unwrap().bytes, 0);
        drop(session);
        drop(foreign);
        drop(manager);
        other_fixture.stop().await;
        fixture.stop().await;
    });
}

#[test]
fn released_active_payloads_stay_charged_and_session_drop_revokes_publishers() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        let handle = publisher.publish(vec![1; 1024]).unwrap();
        let read = manager.claim(&client, &handle).unwrap();
        publisher.release(&handle).unwrap();
        assert_eq!(manager.usage().unwrap().bytes, 1024);
        drop(read);
        assert_eq!(manager.usage().unwrap().bytes, 0);
        let handle = publisher.publish(vec![2; 128]).unwrap();
        let read = manager.claim(&client, &handle).unwrap();
        drop(session);
        assert!(matches!(publisher.publish(vec![]), Err(Error::Closed)));
        assert!(matches!(
            manager.claim(&client, &handle),
            Err(Error::Unavailable)
        ));
        assert_eq!(manager.usage().unwrap().bytes, 128);
        let (stream, _peer) = tokio::io::duplex(64);
        assert_eq!(
            read.send(channel(stream), policy(), pending())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(manager.usage().unwrap().resources, 0);
        drop(manager);
        fixture.stop().await;
    });
}

#[test]
fn expiry_revokes_handles_and_live_read_leases_retain_budget_and_endpoint_ownership() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let session = manager.session(&client).unwrap();
        let handle = session.publisher().publish(vec![4; 256]).unwrap();
        let read = manager.claim(&client, &handle).unwrap();
        manager
            .expire(Instant::now() + Duration::from_secs(61))
            .unwrap();
        assert!(matches!(
            manager.claim(&client, &handle),
            Err(Error::Unavailable)
        ));
        assert_eq!(manager.usage().unwrap().bytes, 256);
        drop(session);
        drop(manager);
        assert!(fixture.endpoint.clone().open_bulk_resources().is_err());
        drop(read);
        let reopened = fixture.endpoint.clone().open_bulk_resources().unwrap();
        assert_eq!(reopened.usage().unwrap().bytes, 0);
        drop(reopened);
        fixture.stop().await;
    });
}

struct Tickets {
    fail: AtomicBool,
}
impl BulkTicketSource for Tickets {
    fn fresh(&self) -> io::Result<[u8; 16]> {
        if self.fail.load(Ordering::Acquire) {
            Err(io::Error::other("fixture entropy failure"))
        } else {
            Ok([3; 16])
        }
    }
}
#[test]
fn failed_entropy_and_collisions_preserve_existing_resources_without_quota_leaks() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let tickets = Arc::new(Tickets {
            fail: AtomicBool::new(true),
        });
        let manager = fixture
            .endpoint
            .clone()
            .open_bulk_resources_with_tickets(tickets.clone())
            .unwrap();
        let session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        assert!(matches!(
            publisher.publish(vec![1; 100]),
            Err(Error::Entropy(_))
        ));
        assert_eq!(manager.usage().unwrap().resources, 0);
        tickets.fail.store(false, Ordering::Release);
        let handle = publisher.publish(vec![1; 100]).unwrap();
        assert!(matches!(
            publisher.publish(vec![2; 200]),
            Err(Error::Capacity)
        ));
        assert_eq!(manager.usage().unwrap().bytes, 100);
        drop(manager.claim(&client, &handle).unwrap());
        publisher.release(&handle).unwrap();
        let replacement = publisher.publish(vec![7; 64]).unwrap();
        assert_eq!(replacement.ticket, handle.ticket);
        assert_ne!(replacement.descriptor.id, handle.descriptor.id);
        assert!(matches!(
            manager.claim(&client, &handle),
            Err(Error::Unavailable)
        ));
        drop(manager.claim(&client, &replacement).unwrap());
        drop(session);
        drop(manager);
        fixture.stop().await;
    });
}

struct StalledTickets {
    calls: std::sync::atomic::AtomicUsize,
    entered: std::sync::Mutex<Option<oneshot::Sender<()>>>,
    released: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}
impl BulkTicketSource for StalledTickets {
    fn fresh(&self) -> io::Result<[u8; 16]> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            self.entered
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(())
                .unwrap();
            self.released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .map_err(io::Error::other)?;
        }
        Ok([call as u8; 16])
    }
}
#[test]
fn stalled_entropy_does_not_lock_the_registry_and_cannot_publish_after_session_close() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let (entered, waiting) = oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let source = Arc::new(StalledTickets {
            calls: std::sync::atomic::AtomicUsize::new(0),
            entered: std::sync::Mutex::new(Some(entered)),
            released: std::sync::Mutex::new(released),
        });
        let manager = fixture
            .endpoint
            .clone()
            .open_bulk_resources_with_tickets(source)
            .unwrap();
        let stalled = manager.session(&client).unwrap();
        let other = manager.session(&client).unwrap();
        let publisher = stalled.publisher();
        let publishing = std::thread::spawn(move || publisher.publish(vec![1; 100]));
        waiting.await.unwrap();
        let (closed, closed_wait) = oneshot::channel();
        let closing = std::thread::spawn(move || {
            drop(stalled);
            let _ = closed.send(());
        });
        let closed_result = timeout(Duration::from_secs(1), closed_wait).await;
        let publisher = other.publisher();
        let (done, completed) = oneshot::channel();
        let independent = std::thread::spawn(move || {
            let result = publisher.publish(vec![2; 200]);
            let _ = done.send(result);
        });
        let independent_result = timeout(Duration::from_secs(1), completed).await;
        // Always release/join workers before asserting, including a regression
        // that incorrectly holds registry state while native entropy is blocked.
        release.send(()).unwrap();
        let result = publishing.join().unwrap();
        closing.join().unwrap();
        independent.join().unwrap();
        assert!(
            closed_result.is_ok(),
            "session close blocked behind entropy"
        );
        assert!(matches!(result, Err(Error::Closed)));
        let handle = independent_result
            .expect("another publisher must progress")
            .unwrap()
            .unwrap();
        drop(manager.claim(&client, &handle).unwrap());
        assert_eq!(manager.usage().unwrap().bytes, 200);
        drop(other);
        assert_eq!(manager.usage().unwrap().bytes, 0);
        drop(manager);
        fixture.stop().await;
    });
}

#[test]
fn release_and_session_close_cancel_active_streams_before_freeing_their_payload_budget() {
    run(async {
        for close in [false, true] {
            let mut fixture = Fixture::new().await;
            let (client, _control) = fixture.client(1).await;
            let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
            let mut session = Some(manager.session(&client).unwrap());
            let publisher = session.as_ref().unwrap().publisher();
            let handle = publisher.publish(vec![9; 1024 * 1024]).unwrap();
            let read = manager.claim(&client, &handle).unwrap();
            let (source, mut stalled_peer) = tokio::io::duplex(64);
            let sending = tokio::spawn(read.send(channel(source), policy(), pending()));
            let mut first = [0];
            tokio::io::AsyncReadExt::read_exact(&mut stalled_peer, &mut first)
                .await
                .unwrap();
            if close {
                drop(session.take());
            } else {
                publisher.release(&handle).unwrap();
            }
            assert_eq!(
                manager.usage().unwrap().bytes,
                1024 * 1024,
                "live sender still owns payload"
            );
            let result = timeout(Duration::from_secs(1), sending)
                .await
                .expect("owner cancellation must interrupt stream I/O")
                .unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert_eq!(manager.usage().unwrap().resources, 0);
            drop(session);
            drop(manager);
            fixture.stop().await;
        }
    });
}

#[test]
fn session_and_global_byte_budgets_count_all_still_live_allocations() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        let first = publisher.publish(vec![0; 12 * 1024 * 1024]).unwrap();
        let second = publisher.publish(vec![1; 12 * 1024 * 1024]).unwrap();
        assert!(matches!(publisher.publish(vec![]), Err(Error::Capacity)));
        let read = manager.claim(&client, &first).unwrap();
        publisher.release(&first).unwrap();
        assert!(matches!(publisher.publish(vec![2]), Err(Error::Capacity)));
        drop(read);
        assert!(publisher.publish(vec![2]).is_ok());
        publisher.release(&second).unwrap();
        assert!(matches!(
            publisher.publish(vec![0; 20 * 1024 * 1024 + 1]),
            Err(Error::TooLarge)
        ));
        drop(session);
        assert_eq!(manager.usage().unwrap().bytes, 0);
        let sessions: Vec<_> = (0..4).map(|_| manager.session(&client).unwrap()).collect();
        for session in &sessions[..3] {
            session
                .publisher()
                .publish(vec![0; 20 * 1024 * 1024])
                .unwrap();
        }
        assert!(matches!(
            sessions[3].publisher().publish(vec![0; 5 * 1024 * 1024]),
            Err(Error::Capacity)
        ));
        assert_eq!(manager.usage().unwrap().bytes, 60 * 1024 * 1024);
        drop(sessions);
        assert_eq!(manager.usage().unwrap().resources, 0);
        let sessions: Vec<_> = (0..64).map(|_| manager.session(&client).unwrap()).collect();
        assert!(matches!(manager.session(&client), Err(Error::Capacity)));
        for session in &sessions {
            session.publisher().publish(vec![]).unwrap();
            session.publisher().publish(vec![]).unwrap();
        }
        assert_eq!(manager.usage().unwrap().resources, 128);
        drop(sessions);
        assert_eq!(manager.usage().unwrap().sessions, 0);
        drop(manager);
        fixture.stop().await;
    });
}

struct GatedJson {
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}
impl serde::Serialize for GatedJson {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.entered.send(()).unwrap();
        let (mutex, condition) = &*self.gate;
        let mut released = mutex.lock().unwrap();
        while !*released {
            released = condition.wait(released).unwrap();
        }
        serializer.serialize_str("captured")
    }
}
fn open_gate(gate: &Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>) {
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}

#[test]
fn cancelled_capture_keeps_shared_worker_permit_until_actual_work_finishes() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let session = manager.session(&client).unwrap();
        let other = manager.session(&client).unwrap();
        let publisher = session.publisher();
        let (entered, mut arrivals) = mpsc::unbounded_channel();
        let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let captures: Vec<_> = (0..4).map(|_| publisher.capture().unwrap()).collect();
        assert!(matches!(other.publisher().capture(), Err(Error::Capacity)));
        let mut jobs = Vec::new();
        for capture in captures {
            jobs.push(tokio::spawn(capture.publish_json(GatedJson {
                entered: entered.clone(),
                gate: gate.clone(),
            })));
        }
        for _ in 0..4 {
            arrivals.recv().await.unwrap();
        }
        for job in jobs {
            job.abort();
            assert!(matches!(job.await, Err(error) if error.is_cancelled()));
        }
        assert!(matches!(other.publisher().capture(), Err(Error::Capacity)));
        // Closing the logical owner must prevent every late worker commit.
        drop(session);
        assert_eq!(manager.usage().unwrap().resources, 0);
        open_gate(&gate);
        timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(first) = other.publisher().capture() {
                    // Wait until all four actual workers have released their permits.
                    let second = other.publisher().capture();
                    let third = other.publisher().capture();
                    let fourth = other.publisher().capture();
                    if second.is_ok() && third.is_ok() && fourth.is_ok() {
                        drop(first);
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(manager.usage().unwrap().resources, 0);
        // A cancelled waiter on an open session must not orphan its late ticket.
        let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let capture = other.publisher().capture().unwrap();
        let held: Vec<_> = (0..3)
            .map(|_| other.publisher().capture().unwrap())
            .collect();
        let job = tokio::spawn(capture.publish_json(GatedJson {
            entered,
            gate: gate.clone(),
        }));
        arrivals.recv().await.unwrap();
        job.abort();
        assert!(matches!(job.await, Err(error) if error.is_cancelled()));
        open_gate(&gate);
        timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(permit) = other.publisher().capture()
                    && manager.usage().unwrap().resources == 0
                {
                    drop(permit);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        drop(held);
        drop(other);
        drop(manager);
        fixture.stop().await;
    });
}

#[test]
fn captured_json_is_owned_bounded_and_released_with_its_cached_publication() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        let publication = publisher
            .capture()
            .unwrap()
            .publish_json(vec!["one", "two"])
            .await
            .unwrap();
        let handle = publication.handle().clone();
        assert_eq!(handle.descriptor.length, br#"["one","two"]"#.len() as u64);
        let read = manager.claim(&client, &handle).unwrap();
        drop(publication);
        assert!(matches!(
            manager.claim(&client, &handle),
            Err(Error::Unavailable)
        ));
        assert_eq!(manager.usage().unwrap().resources, 1);
        drop(read);
        assert_eq!(manager.usage().unwrap().resources, 0);
        assert!(matches!(
            publisher
                .capture()
                .unwrap()
                .publish_json("x".repeat(20 * 1024 * 1024))
                .await,
            Err(Error::TooLarge)
        ));
        assert_eq!(manager.usage().unwrap().resources, 0);
        drop(session);
        drop(manager);
        fixture.stop().await;
    });
}

#[test]
fn shutdown_freezes_admission_and_waits_for_a_cancelled_capture_to_actually_finish() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        let live = publisher.publish(vec![1, 2, 3]).unwrap();
        let (entered, mut observed) = mpsc::unbounded_channel();
        let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        struct OpenOnDrop(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
        impl Drop for OpenOnDrop {
            fn drop(&mut self) {
                open_gate(&self.0);
            }
        }
        let _open_on_failure = OpenOnDrop(gate.clone());
        let job = tokio::spawn(publisher.capture().unwrap().publish_json(GatedJson {
            entered,
            gate: gate.clone(),
        }));
        observed.recv().await.unwrap();
        job.abort();
        assert!(matches!(job.await, Err(error) if error.is_cancelled()));
        let mut stopping = Box::pin(manager.shutdown());
        assert!(
            timeout(Duration::from_millis(20), &mut stopping)
                .await
                .is_err(),
            "actual serializer is still active"
        );
        assert!(matches!(manager.session(&client), Err(Error::Closed)));
        assert!(matches!(publisher.capture(), Err(Error::Closed)));
        assert!(matches!(publisher.publish(vec![]), Err(Error::Closed)));
        assert!(matches!(
            manager.claim(&client, &live),
            Err(Error::Unavailable)
        ));
        open_gate(&gate);
        timeout(Duration::from_secs(3), &mut stopping)
            .await
            .unwrap()
            .unwrap();
        drop(stopping);
        assert_eq!(manager.usage().unwrap().resources, 0);
        drop(session);
        drop(manager);
        fixture.stop().await;
    });
}

async fn fill_upload(
    manager: &cate_engine::BulkResources,
    client: &LocalClient,
    handle: &cate_protocol::BulkHandle,
    data: Vec<u8>,
) {
    let upload = manager.claim_upload(client, handle).unwrap();
    let (sender, receiver) = tokio::io::duplex(511);
    let receiving = tokio::spawn(upload.receive(channel(receiver), policy(), pending()));
    cate_transport::send_bulk(
        sender,
        data.as_slice(),
        handle.descriptor.clone(),
        policy(),
        pending(),
    )
    .await
    .unwrap();
    receiving.await.unwrap().unwrap();
}

#[test]
fn uploads_are_directional_exclusive_immutable_and_control_owned() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let (other, _other) = fixture.client(2).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let session = manager.session(&client).unwrap();
        let other_session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        let data = vec![71; 300_019];
        let handle = publisher
            .reserve_upload(data.len() as u64, sha2::Sha256::digest(&data).into())
            .unwrap();
        assert_eq!(manager.usage().unwrap().bytes, data.len());
        assert!(matches!(
            manager.claim(&client, &handle),
            Err(Error::Unavailable)
        ));
        assert!(matches!(
            manager.claim_upload(&other, &handle),
            Err(Error::Unauthorized)
        ));
        assert!(matches!(publisher.uploaded(&handle), Err(Error::Busy)));
        let upload = manager.claim_upload(&client, &handle).unwrap();
        assert!(matches!(
            manager.claim_upload(&client, &handle),
            Err(Error::Busy)
        ));
        drop(upload);
        let mut modified = handle.clone();
        modified.descriptor.length += 1;
        assert!(matches!(
            manager.claim_upload(&client, &modified),
            Err(Error::Unavailable)
        ));
        fill_upload(&manager, &client, &handle, data.clone()).await;
        let bytes = publisher.uploaded(&handle).unwrap();
        assert_eq!(bytes.bytes(), data);
        assert!(matches!(
            other_session.publisher().uploaded(&handle),
            Err(Error::Unauthorized)
        ));
        assert!(matches!(
            manager.claim_upload(&client, &handle),
            Err(Error::Busy)
        ));
        assert!(publisher.release(&handle).unwrap());
        assert!(!publisher.release(&handle).unwrap());
        assert_eq!(manager.usage().unwrap().bytes, data.len());
        assert!(matches!(
            publisher.uploaded(&handle),
            Err(Error::Unavailable)
        ));
        drop(session);
        drop(other_session);
        drop(manager);
        assert!(fixture.endpoint.clone().open_bulk_resources().is_err());
        assert_eq!(bytes.bytes(), data);
        drop(bytes);
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        let sessions: Vec<_> = (0..4).map(|_| manager.session(&client).unwrap()).collect();
        for session in &sessions[..3] {
            session
                .publisher()
                .reserve_upload(20 * 1024 * 1024, [0; 32])
                .unwrap();
        }
        assert!(matches!(
            sessions[3]
                .publisher()
                .reserve_upload(5 * 1024 * 1024, [0; 32]),
            Err(Error::Capacity)
        ));
        assert_eq!(manager.usage().unwrap().bytes, 60 * 1024 * 1024);
        drop(sessions);
        assert_eq!(manager.usage().unwrap().bytes, 0);
        drop(manager);
        fixture.stop().await;
    });
}

#[test]
fn upload_reservations_share_download_budgets_and_fail_without_leaking_quota() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let tickets = Arc::new(Tickets {
            fail: AtomicBool::new(true),
        });
        let manager = fixture
            .endpoint
            .clone()
            .open_bulk_resources_with_tickets(tickets.clone())
            .unwrap();
        let session = manager.session(&client).unwrap();
        let publisher = session.publisher();
        assert!(matches!(
            publisher.reserve_upload(10, [0; 32]),
            Err(Error::Entropy(_))
        ));
        assert_eq!(manager.usage().unwrap().resources, 0);
        tickets.fail.store(false, Ordering::Release);
        let original = publisher.publish(vec![1; 32]).unwrap();
        assert!(matches!(
            publisher.reserve_upload(17, [0; 32]),
            Err(Error::Capacity)
        ));
        assert_eq!(manager.usage().unwrap().bytes, 32);
        publisher.release(&original).unwrap();
        let upload = publisher.reserve_upload(12 * 1024 * 1024, [0; 32]).unwrap();
        assert_eq!(upload.ticket, original.ticket);
        assert_ne!(upload.descriptor.id, original.descriptor.id);
        assert!(matches!(
            manager.claim_upload(&client, &original),
            Err(Error::Unavailable)
        ));
        let held = manager.claim_upload(&client, &upload).unwrap();
        publisher.release(&upload).unwrap();
        assert_eq!(manager.usage().unwrap().bytes, 12 * 1024 * 1024);
        // The shared budget counts a revoked but still leased incoming resource.
        let second = publisher.publish(vec![2; 12 * 1024 * 1024]).unwrap();
        assert!(matches!(
            publisher.reserve_upload(1, [0; 32]),
            Err(Error::Capacity)
        ));
        assert!(matches!(
            publisher.reserve_upload(20 * 1024 * 1024 + 1, [0; 32]),
            Err(Error::TooLarge)
        ));
        drop(held);
        publisher.release(&second).unwrap();
        drop(session);
        drop(manager);
        fixture.stop().await;
    });
}

#[test]
fn cancelled_or_revoked_uploads_cannot_commit_and_pending_uploads_can_retry() {
    run(async {
        let mut fixture = Fixture::new().await;
        let (client, _control) = fixture.client(1).await;
        let manager = fixture.endpoint.clone().open_bulk_resources().unwrap();
        for mode in 0..4 {
            let session = manager.session(&client).unwrap();
            let publisher = session.publisher();
            let data = b"verified retry";
            let handle = publisher
                .reserve_upload(data.len() as u64, sha2::Sha256::digest(data).into())
                .unwrap();
            let upload = manager.claim_upload(&client, &handle).unwrap();
            let (sender, receiver) = tokio::io::duplex(128);
            let (cancel, cancelled) = oneshot::channel();
            let receive = tokio::spawn(upload.receive(channel(receiver), policy(), async {
                let _ = cancelled.await;
            }));
            // A retained sender that sends no Offer keeps the receiver pending.
            tokio::task::yield_now().await;
            match mode {
                0 => cancel.send(()).unwrap(),
                1 => {
                    publisher.release(&handle).unwrap();
                }
                2 => {
                    manager
                        .expire(Instant::now() + Duration::from_secs(61))
                        .unwrap();
                }
                _ => drop(session),
            }
            assert!(receive.await.unwrap().is_err());
            drop(sender);
            if mode == 0 {
                assert!(matches!(publisher.uploaded(&handle), Err(Error::Busy)));
                let upload = manager.claim_upload(&client, &handle).unwrap();
                let (bad_sender, bad_receiver) = tokio::io::duplex(128);
                let failed =
                    tokio::spawn(upload.receive(channel(bad_receiver), policy(), pending()));
                let wrong = vec![0; data.len()];
                assert!(
                    cate_transport::send_bulk(
                        bad_sender,
                        wrong.as_slice(),
                        handle.descriptor.clone(),
                        policy(),
                        pending()
                    )
                    .await
                    .is_err()
                );
                assert!(failed.await.unwrap().is_err());
                assert!(matches!(publisher.uploaded(&handle), Err(Error::Busy)));
                fill_upload(&manager, &client, &handle, data.to_vec()).await;
                assert_eq!(publisher.uploaded(&handle).unwrap().bytes(), data);
                publisher.release(&handle).unwrap();
            } else {
                assert!(publisher.uploaded(&handle).is_err());
                assert!(matches!(
                    manager.claim_upload(&client, &handle),
                    Err(Error::Unavailable)
                ));
            }
            assert_eq!(manager.usage().unwrap().bytes, 0);
        }
        drop(manager);
        fixture.stop().await;
    });
}
