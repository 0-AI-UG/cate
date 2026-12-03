use ipc_channel::ipc::{self, IpcOneShotServer, IpcReceiver, IpcSender};
use std::time::Duration;

const PAYLOAD: &[u8] = b"cate isolated IPC payload";
type Proof = (Vec<u8>, IpcSender<Vec<u8>>);

fn connect(name: String, expected: u8) {
    let server = IpcSender::<Proof>::connect(name).unwrap();
    let (reply, receipt) = ipc::channel().unwrap();
    let bytes = vec![expected; 8192];
    server.send((bytes.clone(), reply)).unwrap();
    assert_eq!(
        receipt.try_recv_timeout(Duration::from_secs(5)).unwrap(),
        [PAYLOAD, bytes.as_slice()].concat()
    );
}

fn accept(server: IpcOneShotServer<Proof>, expected: u8) {
    let (_, (bytes, receipt)): (IpcReceiver<Proof>, Proof) = server.accept().unwrap();
    assert_eq!(bytes, vec![expected; 8192]);
    receipt.send([PAYLOAD, bytes.as_slice()].concat()).unwrap();
}

#[cfg(all(target_os = "macos", not(feature = "force-inprocess")))]
fn main() {
    let mut args = std::env::args();
    let _ = args.next();
    if let Some(name) = args.next() {
        connect(name, 7);
        return;
    }
    ipc_channel::set_bootstrap_prefix(format!("org.cate.servo-ipc.{}.", std::process::id()));
    let (server, name) = IpcOneShotServer::new().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .arg(name)
        .spawn()
        .unwrap();
    accept(server, 7);
    assert!(child.wait().unwrap().success());
    println!(
        "macOS Mach one-shot channel transferred 8192 bytes and a reply channel across two processes"
    );
}

#[cfg(feature = "force-inprocess")]
fn main() {
    let (first, first_name) = IpcOneShotServer::new().unwrap();
    let (second, second_name) = IpcOneShotServer::new().unwrap();
    assert_ne!(first_name, second_name);
    for name in [&first_name, &second_name] {
        assert_eq!(
            uuid::Uuid::parse_str(name).unwrap().get_version(),
            Some(uuid::Version::Random)
        );
    }
    std::thread::scope(|scope| {
        scope.spawn(|| connect(first_name, 5));
        scope.spawn(|| connect(second_name, 6));
        accept(second, 6);
        accept(first, 5);
    });
    println!(
        "in-process UUID v4 one-shot channels transferred independent payloads and reply channels"
    );
}
