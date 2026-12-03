use cate_foundation::{
    paths::{DataPaths, WorkspacePaths},
    sha256_reader,
};
use cate_protocol::Message;
use cate_transport::{Frame, FrameReader, FrameWriter, LocalListener, connect_local};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    fs,
    future::pending,
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::UnixStream,
    task::JoinSet,
    time::timeout,
};

#[test]
#[ignore = "private one-shot bulk relay for the signed Browser Library fixture"]
fn relay_native_browser_download_fixture() {
    let root = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
    let workspace = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap());
    let source = PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_DOWNLOAD_FIXTURE").unwrap());
    assert_eq!(workspace.parent(), Some(root.as_path()));
    assert_eq!(source.parent(), Some(root.as_path()));
    let fixture = sha256_reader(fs::File::open(source).unwrap()).unwrap();
    assert!(fixture.0 > cate_protocol::BULK_CHUNK_BYTES as u64);
    let paths = WorkspacePaths::new(&workspace, &DataPaths::new(&root.join("d")).unwrap()).unwrap();
    let published = paths.socket();
    let engine = published.with_file_name("bulk.sock");
    let held_marker = root.join("download-relay-held");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            // The signed runner owns the whole private fixture and installed
            // this runtime immediately before starting the relay.
            drop(connect_local(&published).await.unwrap());
            renameat_with(CWD, &published, CWD, &engine, RenameFlags::NOREPLACE).unwrap();
            let listener = LocalListener::bind(&published).unwrap();
            drop(connect_local(&engine).await.unwrap());
            fs::write(root.join("download-relay-ready"), b"ready\n").unwrap();

            let claimed = std::sync::Arc::new(AtomicBool::new(false));
            let mut peers = JoinSet::new();
            let _ = timeout(Duration::from_secs(90), async {
                loop {
                    tokio::select! {
                        stream = listener.accept(), if peers.len() < 16 => {
                            let stream = stream.unwrap();
                            let engine = engine.clone();
                            let claimed = claimed.clone();
                            let held_marker = held_marker.clone();
                            peers.spawn(async move {
                                if let Err(error) = relay(stream, &engine, fixture, &claimed, &held_marker).await {
                                    eprintln!("Private download relay closed a connection: {error}");
                                }
                            });
                        }
                        finished = peers.join_next(), if !peers.is_empty() => {
                            finished.unwrap().unwrap();
                        }
                    }
                }
            }).await;
        });
}

async fn relay(
    app: UnixStream,
    engine_path: &Path,
    fixture: (u64, [u8; 32]),
    claimed: &AtomicBool,
    held_marker: &Path,
) -> io::Result<()> {
    let engine = connect_local(engine_path).await?;
    let (app_read, app_write) = app.into_split();
    let (engine_read, engine_write) = engine.into_split();
    let mut from_app = FrameReader::new(app_read);
    let mut to_engine = FrameWriter::new(engine_write);
    let Some(hello) = from_app.next_frame().await? else {
        return Ok(());
    };
    let hold = matches!(
        &hello,
        Frame::Control(Message::Hello { version })
            if version.bulk.as_ref().is_some_and(|handle|
                (handle.descriptor.length, handle.descriptor.sha256) == fixture)
    ) && !claimed.swap(true, Ordering::AcqRel);
    to_engine.enqueue(&hello)?;
    to_engine.flush().await?;
    tokio::select! {
        result = forward(from_app, to_engine, None) => {
            result?;
            if hold && held_marker.is_file() {
                fs::write(held_marker.with_file_name("download-relay-retired"), b"client closed\n")?;
            }
            Ok(())
        },
        result = forward(FrameReader::new(engine_read), FrameWriter::new(app_write),
                         hold.then_some(held_marker)) => result,
    }
}

async fn forward<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    mut reader: FrameReader<R>,
    mut writer: FrameWriter<W>,
    hold_after_binary: Option<&Path>,
) -> io::Result<()> {
    while let Some(frame) = reader.next_frame().await? {
        writer.enqueue(&frame)?;
        writer.flush().await?;
        if let Some(marker) = hold_after_binary
            && matches!(frame, Frame::Binary(_))
        {
            fs::write(marker, b"first frame forwarded\n")?;
            // The companion direction detects the cancelled client socket's
            // EOF and drops both relay halves, allowing the real sender to
            // release its read lease. The retry opens a fresh unstalled relay.
            return pending().await;
        }
    }
    Ok(())
}
