use super::*;
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs::OpenOptions, future, os::windows::fs::OpenOptionsExt, process::Command};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

const READY: &str = "CATE_PIPE_READY ";
const PIPE_ENV: &str = "CATE_TEST_LOCAL_WINDOWS_PIPE";
const DEADLINE: Duration = Duration::from_secs(5);

fn fixture_pipe(fixture: &TestRun) -> PathBuf {
    PathBuf::from(format!(
        r"\\.\pipe\{}",
        fixture.root().file_name().unwrap().to_str().unwrap()
    ))
}

fn assert_occupied(path: &Path) {
    assert!(
        matches!(LocalListener::bind(path), Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
    );
}

#[tokio::test]
async fn pipe_retains_name_and_accepts_successive_connections() {
    let fixture = TestRun::new().unwrap();
    let path = fixture_pipe(&fixture);
    let listener = LocalListener::bind(&path).unwrap();
    assert!(
        timeout(Duration::from_millis(10), listener.accept())
            .await
            .is_err()
    );
    timeout(DEADLINE, async {
        let mut first_client = connect_local(&path).await.unwrap();
        // The first connection occupies the only instance until accept publishes its successor.
        assert!(
            timeout(Duration::from_millis(20), connect_local(&path))
                .await
                .is_err()
        );
        let mut first_server = listener.accept().await.unwrap();
        assert_occupied(&path);

        let mut second_client = connect_local(&path).await.unwrap();
        let mut second_server = listener.accept().await.unwrap();
        assert_occupied(&path);

        first_client.write_u8(20).await.unwrap();
        second_client.write_u8(30).await.unwrap();
        assert_eq!(first_server.read_u8().await.unwrap(), 20);
        assert_eq!(second_server.read_u8().await.unwrap(), 30);

        second_server.write_u8(31).await.unwrap();
        assert_eq!(second_client.read_u8().await.unwrap(), 31);
        drop(second_client);
        drop(second_server);
        assert_occupied(&path);

        first_server.write_u8(21).await.unwrap();
        assert_eq!(first_client.read_u8().await.unwrap(), 21);
    })
    .await
    .expect("pipe exchange within deadline");
    assert_occupied(&path);
    drop(listener);
    let _next = LocalListener::bind(&path).unwrap();
}

#[tokio::test]
async fn pipe_accepts_again_after_client_closes_before_accept() {
    let fixture = TestRun::new().unwrap();
    let path = fixture_pipe(&fixture);
    let listener = LocalListener::bind(&path).unwrap();
    // A synchronous handle closes immediately without an outstanding
    // overlapped read delaying the close on the Tokio event loop.
    let abandoned = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    drop(abandoned);
    assert_occupied(&path);

    timeout(DEADLINE, async {
        let server = async {
            let mut stream = listener.accept().await.unwrap();
            assert_occupied(&path);
            assert_eq!(stream.read_u8().await.unwrap(), 42);
            stream.write_u8(43).await.unwrap();
        };
        let client = async {
            let mut stream = connect_local(&path).await.unwrap();
            stream.write_u8(42).await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), 43);
        };
        tokio::join!(server, client);
    })
    .await
    .expect("pipe exchange after abandoned client within deadline");
}

#[tokio::test]
async fn pipe_excludes_other_processes_and_releases_after_owner_exit() {
    let fixture = TestRun::new().unwrap();
    let path = fixture_pipe(&fixture);
    let mut child = FixtureProcess::spawn(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "--nocapture",
                "tests::pipe_owner_child",
            ])
            .env(PIPE_ENV, &path),
    )
    .unwrap();
    assert_eq!(child.read_json(READY).await.unwrap(), true);
    assert_occupied(&path);

    let mut stream = timeout(DEADLINE, connect_local(&path))
        .await
        .unwrap()
        .unwrap();
    child.kill().unwrap();
    assert!(!child.wait().await.unwrap().success());
    let mut bytes = [0; 1];
    match timeout(DEADLINE, stream.read(&mut bytes))
        .await
        .expect("pipe did not close after owner exit")
    {
        Ok(0) => {}
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
        other => panic!("unexpected result after pipe owner exit: {other:?}"),
    }
    drop(stream);
    assert!(
        matches!(timeout(DEADLINE, connect_local(&path)).await.unwrap(), Err(error) if error.kind() == io::ErrorKind::NotFound)
    );
    let _new_owner = LocalListener::bind(&path).unwrap();
}

#[tokio::test]
#[ignore = "spawned as the actual named-pipe endpoint owner"]
async fn pipe_owner_child() {
    let path = PathBuf::from(std::env::var_os(PIPE_ENV).unwrap());
    let _listener = LocalListener::bind(&path).unwrap();
    println!("{READY}true");
    future::pending::<()>().await;
}

#[tokio::test]
async fn pipe_with_the_default_broader_acl_is_rejected() {
    let fixture = TestRun::new().unwrap();
    let path = fixture_pipe(&fixture);
    let listener = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&path)
        .unwrap();
    let unchecked = ClientOptions::new()
        .open(&path)
        .expect("same-user raw dial");
    timeout(DEADLINE, listener.connect())
        .await
        .unwrap()
        .unwrap();
    listener.disconnect().unwrap();
    drop(unchecked);
    let error = timeout(DEADLINE, connect_local(&path))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        error.raw_os_error(),
        None,
        "adapter must reject the dial itself"
    );
}

#[tokio::test]
async fn endpoints_require_a_valid_local_pipe_address() {
    let too_long = format!(r"\\.\pipe\{}", "x".repeat(256));
    for address in [
        "runtime.sock",
        r"\\remote\pipe\cate",
        r"\\.\pipe\",
        r"\\.\pipe\bad\name",
        "\\\\.\\pipe\\bad\0name",
        too_long.as_str(),
    ] {
        let path = Path::new(address);
        assert!(
            matches!(LocalListener::bind(path), Err(error) if error.kind() == io::ErrorKind::InvalidInput)
        );
        assert!(
            matches!(connect_local(path).await, Err(error) if error.kind() == io::ErrorKind::InvalidInput)
        );
    }
}
