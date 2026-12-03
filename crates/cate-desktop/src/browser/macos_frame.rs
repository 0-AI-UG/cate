use gpui_apple::metal_surface_copy::MetalSurfaceCopy;
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use std::io;
use tokio::sync::oneshot;

/// Copies a borrowed browser IOSurface into a pixel buffer owned by the
/// Desktop. Keep this adapter and the returned buffer on the GPUI thread.
pub struct MacosFrameCopy {
    copier: MetalSurfaceCopy,
    pending: Option<oneshot::Receiver<()>>,
}

impl MacosFrameCopy {
    pub fn new() -> io::Result<Self> {
        let copier = MetalSurfaceCopy::new().map_err(io::Error::other)?;
        Ok(Self {
            copier,
            pending: None,
        })
    }

    /// Submit the GPU copy from the CoreVideo wrapper for the admitted
    /// IOSurface. Hold the producer's frame until the GPU has drained.
    pub fn start(&mut self, source: &CVPixelBuffer) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "a browser frame copy is already pending",
            ));
        }
        let (finished, ready) = oneshot::channel();
        self.copier
            .start(source, move || {
                let _ = finished.send(());
            })
            .map_err(io::Error::other)?;
        self.pending = Some(ready);
        Ok(())
    }

    /// Wait for Metal without blocking the GPUI thread. Cancelling this wait
    /// keeps the pending copy so a later call can drain the same operation.
    /// A completion error requires retiring the source host instead of
    /// releasing its frame as successfully copied.
    pub async fn complete(&mut self) -> io::Result<CFRetained<CVPixelBuffer>> {
        let ready = self.pending.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "no browser frame copy is pending",
            )
        })?;
        let wake = ready.await;
        self.pending = None;
        wake.map_err(|_| io::Error::other("Metal dropped the browser frame completion"))?;
        self.copier
            .take_completed()
            .ok_or_else(|| io::Error::other("Metal signaled a browser frame without a result"))?
            .map_err(io::Error::other)
    }
}
