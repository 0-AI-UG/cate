//! Deliberate departure (Electron `lifetime.test.ts`, `daemon.test.ts`).

use super::*;
use cate_transport::{FrameReader, FrameWriter, LocalClientStream};
use tokio::io::{ReadHalf, WriteHalf};

/// Long enough that a stop within `LEFT_WAIT` is only the deliberate one.
const GRACE: Duration = Duration::from_secs(30);
const LEFT_WAIT: Duration = Duration::from_secs(8);

struct Peer {
    read: FrameReader<ReadHalf<LocalClientStream>>,
    write: FrameWriter<WriteHalf<LocalClientStream>>,
    next: u64,
}

impl Peer {
    async fn connect(config: &EngineConfig, key: u8) -> Self {
        let connection = NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            declaration(key),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (read, write) = connection.into_parts();
        Self {
            read,
            write,
            next: 1,
        }
    }

    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        let id = self.next;
        self.next += 1;
        self.write
            .enqueue(&Frame::Control(M::request(id, params).unwrap()))
            .unwrap();
        self.write.flush().await.unwrap();
        loop {
            if let Some(Frame::Control(Message::Response { id: got, reply })) =
                self.read.next_frame().await.unwrap()
                && got == id
            {
                let Reply::Ok(value) = reply else {
                    panic!("{} failed: {reply:?}", M::SPEC.name);
                };
                return M::decode_output(value).unwrap();
            }
        }
    }
}

#[tokio::test]
async fn the_runtime_stops_soon_after_its_last_client_left_on_purpose() {
    let (_fixture, config) = idle_workspace();
    let runtime = config.start_local_terminals().await.unwrap();
    let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(GRACE)));
    let mut peer = Peer::connect(&config, 1).await;
    assert_eq!(
        peer.call::<rpc::WhenLeft>(&()).await,
        rpc::LeaveOutcome {
            stops: true,
            other_devices: vec![],
            work: vec![],
        }
    );
    peer.call::<rpc::Leave>(&()).await;
    assert!(
        timeout(Duration::from_secs(3), &mut serving).await.is_err(),
        "a leaving client that is still connected holds the runtime"
    );
    let left = Instant::now();
    drop(peer);
    timeout(LEFT_WAIT, serving)
        .await
        .expect("the runtime must stop once its client left")
        .unwrap()
        .unwrap();
    assert!(left.elapsed() >= Duration::from_millis(1900));
    assert!(!config.runtime.socket().exists());
}

#[tokio::test]
async fn another_device_or_a_dropped_connection_keeps_the_full_grace_period() {
    let (_fixture, config) = idle_workspace();
    let runtime = config.start_local_terminals().await.unwrap();
    let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(GRACE)));
    let mut leaving = Peer::connect(&config, 1).await;
    let mut dropping = Peer::connect(&config, 2).await;
    // Its first answer proves the runtime admitted it.
    dropping.call::<rpc::LifetimePolicy>(&()).await;
    let outcome = leaving.call::<rpc::WhenLeft>(&()).await;
    assert!(!outcome.stops);
    assert_eq!(outcome.other_devices, ["lifetime-fixture-2"]);
    leaving.call::<rpc::Leave>(&()).await;
    drop(leaving);
    assert!(timeout(Duration::from_secs(3), &mut serving).await.is_err());
    drop(dropping);
    assert!(
        timeout(Duration::from_secs(4), &mut serving).await.is_err(),
        "a dropped connection must wait the full grace period"
    );
    serving.abort();
}

#[tokio::test]
async fn work_that_the_policy_keeps_survives_a_deliberate_leave() {
    let (_fixture, config) = idle_workspace();
    let runtime = config.start_local_terminals().await.unwrap();
    let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(GRACE)));
    let mut peer = Peer::connect(&config, 1).await;
    let policy = peer.call::<rpc::LifetimePolicy>(&()).await;
    peer.call::<rpc::SetAlwaysAvailable>(&rpc::LifetimeChange {
        epoch: policy.epoch,
        expected_revision: policy.revision,
        always_available: true,
    })
    .await;
    assert!(!peer.call::<rpc::WhenLeft>(&()).await.stops);
    peer.call::<rpc::Leave>(&()).await;
    drop(peer);
    assert!(timeout(Duration::from_secs(4), &mut serving).await.is_err());
    serving.abort();
}
