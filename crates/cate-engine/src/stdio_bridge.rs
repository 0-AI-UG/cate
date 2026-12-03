use cate_transport::LocalClientStream;
use std::{
    io::{self, Read, Write},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, split},
    sync::{mpsc, oneshot},
};

const CHUNK: usize = 64 * 1024;
const STALL: Duration = Duration::from_secs(5);

/// This command runs in its own process. Blocking stdio workers own only their
/// stdio handle and a bounded queue, never a socket/runtime lease. They are OS
/// threads (not Tokio blocking jobs): process exit can end a blocked pipe read
/// after remote close without hanging Tokio's runtime destructor.
pub async fn forward(stream: LocalClientStream) -> io::Result<()> {
    let (input, mut incoming) = mpsc::channel(2);
    std::thread::Builder::new()
        .name("bridge-stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut bytes = vec![0; CHUNK];
                match stdin.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(length) => {
                        bytes.truncate(length);
                        if input.blocking_send(Ok(bytes)).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        let _ = input.blocking_send(Err(error));
                        break;
                    }
                }
            }
        })?;
    let (outgoing, mut output) = mpsc::channel::<(Vec<u8>, oneshot::Sender<io::Result<()>>)>(2);
    let (finished, flushed) = oneshot::channel();
    std::thread::Builder::new()
        .name("bridge-stdout".into())
        .spawn(move || {
            let result = (|| {
                let mut stdout = io::stdout().lock();
                while let Some((bytes, acknowledged)) = output.blocking_recv() {
                    let result = stdout.write_all(&bytes).and_then(|()| stdout.flush());
                    let failed = result.is_err();
                    let _ = acknowledged.send(result);
                    if failed {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "bridge stdout write failed",
                        ));
                    }
                }
                Ok::<_, io::Error>(())
            })();
            let _ = finished.send(result);
        })?;
    let (mut read, mut write) = split(stream);
    let sending = async {
        while let Some(bytes) = incoming.recv().await {
            tokio::time::timeout(STALL, write.write_all(&bytes?))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "bridge upstream stalled")
                })??;
        }
        Ok::<_, io::Error>(())
    };
    let receiving = async {
        loop {
            let mut bytes = vec![0; CHUNK];
            let length = read.read(&mut bytes).await?;
            if length == 0 {
                return Ok::<_, io::Error>(());
            }
            bytes.truncate(length);
            let (acknowledged, written) = oneshot::channel();
            tokio::time::timeout(STALL, async {
                outgoing.send((bytes, acknowledged)).await.map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "bridge stdout closed")
                })?;
                written
                    .await
                    .map_err(|_| io::Error::other("bridge stdout worker stopped"))?
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "bridge stdout stalled"))??;
        }
    };
    // Either EOF closes the logical connection. Frames are opaque; the bridge
    // never grants scope, selects compatibility or parses client declarations.
    let copied = tokio::select! { result = sending => result, result = receiving => result };
    drop(read);
    drop(write);
    drop(outgoing);
    copied?;
    tokio::time::timeout(STALL, flushed)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "bridge stdout flush stalled"))?
        .map_err(|_| io::Error::other("bridge stdout worker stopped"))?
}
