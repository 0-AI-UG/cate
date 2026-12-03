use crate::metal_renderer::{MetalRenderer, core_video_texture, create_core_video_texture_cache};
use anyhow::{Context as _, Result, ensure};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFType};
use objc2_core_video::{
    CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer, CVPixelBufferCreate,
    CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLDevice, MTLOrigin, MTLPixelFormat, MTLSize,
};
use std::{
    cell::Cell,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_SIDE: usize = 4096;
const MAX_FRAME_BYTES: usize = MAX_SIDE * MAX_SIDE * 4;

/// Copies an IOSurface-backed 32BGRA pixel buffer into separately owned
/// CoreVideo storage on the same Metal device selected by the compositor.
/// One copy may be outstanding until its result is taken.
pub struct MetalSurfaceCopy {
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    cache: CFRetained<CVMetalTextureCache>,
    pending: Option<Pending>,
}

struct Pending {
    command: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
    destination: CFRetained<CVPixelBuffer>,
    ready: Arc<AtomicBool>,
}

impl MetalSurfaceCopy {
    pub fn new() -> Result<Self> {
        let device = MetalRenderer::create_device()?;
        let queue = device
            .newCommandQueue()
            .context("creating Metal surface copy queue")?;
        let cache = create_core_video_texture_cache(&device)?;
        Ok(Self {
            queue,
            cache,
            pending: None,
        })
    }

    /// Submit a GPU copy and return without waiting. The completion callback
    /// can run on a Metal thread and may wake the owner to take the result.
    /// The producer must leave the source pixels unchanged until completion.
    pub fn start(
        &mut self,
        source: &CVPixelBuffer,
        finished: impl FnOnce() + Send + 'static,
    ) -> Result<()> {
        ensure!(
            self.pending.is_none(),
            "a Metal surface copy is already outstanding"
        );
        let (width, height) = bgra_dimensions(source)?;
        let destination = allocate_buffer(width, height, kCVPixelFormatType_32BGRA)?;
        let source_texture = core_video_texture(
            &self.cache,
            source,
            MTLPixelFormat::BGRA8Unorm,
            width,
            height,
            0,
        )
        .context("mapping the source IOSurface")?;
        let destination_texture = core_video_texture(
            &self.cache,
            &destination,
            MTLPixelFormat::BGRA8Unorm,
            width,
            height,
            0,
        )
        .context("mapping the destination IOSurface")?;
        let source_metal = CVMetalTextureGetTexture(&source_texture)
            .context("getting the source Metal texture")?;
        let destination_metal = CVMetalTextureGetTexture(&destination_texture)
            .context("getting the destination Metal texture")?;
        let command = self
            .queue
            .commandBuffer()
            .context("creating Metal surface copy command")?;
        let blit = command
            .blitCommandEncoder()
            .context("encoding Metal surface copy")?;
        let origin = MTLOrigin { x: 0, y: 0, z: 0 };
        let size = MTLSize {
            width,
            height,
            depth: 1,
        };
        // SAFETY: Both nonplanar BGRA textures have the validated dimensions.
        // The Metal completion handler retains both CoreVideo texture wrappers.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                &source_metal, 0, 0, origin, size, &destination_metal, 0, 0, origin,
            );
        }
        blit.endEncoding();

        let ready = Arc::new(AtomicBool::new(false));
        let completed = Arc::clone(&ready);
        let resources = Cell::new(Some((source_texture, destination_texture, finished)));
        let completion = RcBlock::new(
            move |_: ptr::NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                if let Some((source, destination, finished)) = resources.take() {
                    drop((source, destination));
                    completed.store(true, Ordering::Release);
                    finished();
                }
            },
        );
        // SAFETY: As in the compositor, Metal copies the live block and calls
        // it once. CoreVideo wrappers are only released on the completion thread.
        unsafe { command.addCompletedHandler(RcBlock::as_ptr(&completion)) };
        self.pending
            .insert(Pending {
                command,
                destination,
                ready,
            })
            .command
            .commit();
        Ok(())
    }

    /// Take the destination only after successful GPU completion. A failed
    /// command also releases the slot. Polling never waits for the GPU.
    pub fn take_completed(&mut self) -> Option<Result<CFRetained<CVPixelBuffer>>> {
        let pending = self
            .pending
            .take_if(|pending| pending.ready.load(Ordering::Acquire))?;
        Some(
            if pending.command.status() == MTLCommandBufferStatus::Completed {
                Ok(pending.destination)
            } else if let Some(error) = pending.command.error() {
                Err(anyhow::anyhow!("Metal surface copy failed: {}", &*error))
            } else {
                Err(anyhow::anyhow!("Metal surface copy failed"))
            },
        )
    }
}

fn bgra_dimensions(source: &CVPixelBuffer) -> Result<(usize, usize)> {
    ensure!(
        !CVPixelBufferIsPlanar(source)
            && CVPixelBufferGetPixelFormatType(source) == kCVPixelFormatType_32BGRA,
        "Metal surface copy requires nonplanar 32BGRA"
    );
    let width = CVPixelBufferGetWidth(source);
    let height = CVPixelBufferGetHeight(source);
    ensure!(
        (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height),
        "Metal surface dimensions exceed the supported range"
    );
    let stride = CVPixelBufferGetBytesPerRow(source);
    ensure!(
        stride >= width * 4
            && stride
                .checked_mul(height)
                .is_some_and(|size| size <= MAX_FRAME_BYTES),
        "Metal surface stride exceeds the supported frame size"
    );
    Ok((width, height))
}

fn allocate_buffer(
    width: usize,
    height: usize,
    pixel_format: u32,
) -> Result<CFRetained<CVPixelBuffer>> {
    let properties = CFDictionary::<CFType, CFType>::empty();
    // SAFETY: The CoreVideo constants are statically defined dictionary keys.
    let keys = unsafe {
        [
            kCVPixelBufferIOSurfacePropertiesKey,
            kCVPixelBufferMetalCompatibilityKey,
        ]
    };
    let values: [&CFType; 2] = [&properties, CFBoolean::new(true)];
    let attributes = CFDictionary::from_slices(&keys, &values);
    let mut buffer = ptr::null_mut();
    // SAFETY: The attributes have the CoreVideo types associated with these
    // keys, and the output pointer is writable.
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            width,
            height,
            pixel_format,
            Some(attributes.as_opaque()),
            ptr::NonNull::from(&mut buffer),
        )
    };
    ensure!(
        status == kCVReturnSuccess,
        "allocating the owned Metal copy buffer: status {status}"
    );
    let buffer = ptr::NonNull::new(buffer).context("getting the owned Metal copy buffer")?;
    // SAFETY: A successful create call transfers this buffer to the caller.
    Ok(unsafe { CFRetained::from_raw(buffer) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, ContentMask, DevicePixels, PaintSurface, Point, ScaledPixels, Scene, size};
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    };
    use std::{slice, sync::mpsc, time::Duration};

    fn fill(source: &CVPixelBuffer, left: [u8; 4], right: [u8; 4]) {
        // SAFETY: The valid buffer has a writable base address for its locked lifetime.
        unsafe {
            assert_eq!(
                CVPixelBufferLockBaseAddress(source, CVPixelBufferLockFlags::empty()),
                kCVReturnSuccess
            );
            let stride = CVPixelBufferGetBytesPerRow(source);
            let height = CVPixelBufferGetHeight(source);
            let pixels = CVPixelBufferGetBaseAddress(source).cast::<u8>();
            assert!(!pixels.is_null() && stride >= 16 * 4);
            for row in slice::from_raw_parts_mut(pixels, stride * height).chunks_exact_mut(stride) {
                for (column, pixel) in row[..16 * 4].chunks_exact_mut(4).enumerate() {
                    pixel.copy_from_slice(if column < 8 { &left } else { &right });
                }
            }
            assert_eq!(
                CVPixelBufferUnlockBaseAddress(source, CVPixelBufferLockFlags::empty()),
                kCVReturnSuccess
            );
        }
    }

    #[test]
    fn copy_bgra_to_independent_iosurface_before_gpui_paints() -> Result<()> {
        let mut copier = MetalSurfaceCopy::new()?;
        let source = allocate_buffer(16, 16, kCVPixelFormatType_32BGRA)?;
        fill(&source, [187, 103, 29, 255], [43, 169, 241, 255]);
        let (finished, wait) = mpsc::sync_channel(1);
        copier.start(&source, move || {
            let _ = finished.try_send(());
        })?;
        assert!(copier.start(&source, || {}).is_err());
        wait.recv_timeout(Duration::from_secs(5))?;
        let destination = copier
            .take_completed()
            .context("missing completed Metal copy")??;
        assert!(copier.take_completed().is_none());

        // Overwrite the producer's pixels after completion. The compositor
        // must still present the independent destination's original colors.
        fill(&source, [0, 0, 0, 255], [0, 0, 0, 255]);
        let mut scene = Scene::default();
        let bounds = Bounds {
            origin: Point::default(),
            size: size(ScaledPixels(16.0), ScaledPixels(16.0)),
        };
        scene.insert_primitive(PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            image_buffer: destination,
        });
        scene.finish();
        let mut renderer = MetalRenderer::new_headless(Default::default())?;
        let image =
            renderer.render_scene_to_image(&scene, size(DevicePixels(16), DevicePixels(16)))?;
        assert_eq!(image.get_pixel(4, 4).0, [29, 103, 187, 255]);
        assert_eq!(image.get_pixel(12, 4).0, [241, 169, 43, 255]);
        Ok(())
    }

    #[test]
    fn copy_rejects_wrong_format_and_oversized_buffers() -> Result<()> {
        let mut copier = MetalSurfaceCopy::new()?;
        let nv12 = allocate_buffer(16, 16, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange)?;
        assert!(
            copier
                .start(&nv12, || {})
                .unwrap_err()
                .to_string()
                .contains("nonplanar 32BGRA")
        );
        let wide = allocate_buffer(MAX_SIDE + 1, 1, kCVPixelFormatType_32BGRA)?;
        assert!(
            copier
                .start(&wide, || {})
                .unwrap_err()
                .to_string()
                .contains("dimensions")
        );
        assert!(copier.take_completed().is_none());
        Ok(())
    }
}
