#![allow(unsafe_code)]

use super::*;
use cate_protocol::file_rpc::FilePath;
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr::{self, NonNull},
    sync::atomic::{AtomicUsize, Ordering},
};

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferCreateWithBytes(
        allocator: *const c_void,
        width: usize,
        height: usize,
        pixel_format: u32,
        bytes: *mut c_void,
        row_bytes: usize,
        release: unsafe extern "C" fn(*mut c_void, *const c_void),
        context: *mut c_void,
        attributes: *const c_void,
        buffer: *mut *mut CVPixelBuffer,
    ) -> i32;
}

const WIDTH: usize = 16;
const HEIGHT: usize = 12;
const ROW_BYTES: usize = WIDTH * 4;
type Pixels = [u8; HEIGHT * ROW_BYTES];

fn captured_frame(demand: BrowserCanvasDemand, releases: &Arc<AtomicUsize>) -> Frame {
    let pixels = Box::into_raw(Box::new([0xC7; HEIGHT * ROW_BYTES]));
    let context = Arc::into_raw(Arc::clone(releases));
    let mut buffer = ptr::null_mut();
    // SAFETY: Both allocations remain live until CoreVideo calls release_pixels,
    // or are reclaimed below if creation fails. Buffer is a writable out parameter.
    let status = unsafe {
        CVPixelBufferCreateWithBytes(
            ptr::null(),
            WIDTH,
            HEIGHT,
            u32::from_be_bytes(*b"BGRA"),
            pixels.cast(),
            ROW_BYTES,
            release_pixels,
            context.cast_mut().cast(),
            ptr::null(),
            &mut buffer,
        )
    };
    if status != 0 {
        // SAFETY: CoreVideo did not adopt the allocations on failure.
        unsafe { release_pixels(context.cast_mut().cast(), pixels.cast()) };
    }
    assert_eq!(
        status, 0,
        "could not allocate the native PDF backing buffer"
    );
    // SAFETY: Successful creation gives us one owned retain.
    let buffer = unsafe { CFRetained::from_raw(NonNull::new(buffer).unwrap()) };
    Frame {
        demand,
        buffer,
        wheel: false,
        click: false,
        keyboard: false,
    }
}

unsafe extern "C" fn release_pixels(context: *mut c_void, bytes: *const c_void) {
    // SAFETY: Exactly these two allocations were transferred to CoreVideo
    // for the lifetime of this pixel buffer.
    let releases = unsafe { Arc::from_raw(context.cast::<AtomicUsize>()) };
    drop(unsafe { Box::from_raw(bytes.cast::<Pixels>().cast_mut()) });
    releases.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn pdf_viewport_releases_native_backing_when_hidden_and_requests_a_fresh_frame_on_return() {
    let snapshot = PdfFilesSnapshot {
        generation: 7,
        attachment: 3,
        path: FilePath::Utf8("report.pdf".into()),
    };
    let mut visual = Visual::default();
    let releases = Arc::new(AtomicUsize::new(0));
    let dimensions = Some((WIDTH as u16, HEIGHT as u16));
    assert!(visual.demand.is_none() && visual.frame.is_none());

    visual.measure(&snapshot, dimensions);
    let first = visual.demand.clone().unwrap();
    visual.frame = Some(captured_frame(first.clone(), &releases));
    visual.measure(&snapshot, dimensions);
    assert_eq!(visual.frame.as_ref().unwrap().demand, first);
    assert_eq!(releases.load(Ordering::SeqCst), 0);

    visual.measure(&snapshot, None);
    assert!(visual.frame.is_none() && visual.demand.is_none());
    assert_eq!(releases.load(Ordering::SeqCst), 1);

    visual.measure(&snapshot, dimensions);
    let resumed = visual.demand.clone().unwrap();
    assert_eq!(resumed.generation, first.generation + 1);
    assert!(snapshot.matches_demand(&resumed));
    assert!(visual.frame.is_none());
    visual.frame = Some(captured_frame(resumed, &releases));
    drop(visual);
    assert_eq!(releases.load(Ordering::SeqCst), 2);
}

#[test]
fn closing_pdf_preview_with_a_frame_pending_retires_its_exact_capture_demand() {
    let folder = DesktopWorkspace::Local(PathBuf::from("/pdf-fixture"));
    let snapshot = Arc::new(PdfFilesSnapshot {
        generation: 7,
        attachment: 3,
        path: FilePath::Utf8("report.pdf".into()),
    });
    let (requests, _) = mpsc::channel(1);
    let (demand, mut published) = watch::channel(CanvasDemand {
        folder: Some(folder.clone()),
        ..Default::default()
    });
    let viewer = PdfViewer::new(
        folder.clone(),
        Arc::clone(&snapshot),
        requests.clone(),
        demand.clone(),
    );
    viewer
        .visual
        .borrow_mut()
        .measure(&snapshot, Some((800, 600)));
    let pending = viewer.visual.borrow().demand.clone().unwrap();
    assert!(viewer.visual.borrow().frame.is_none());
    demand.send_modify(|current| current.pdf = Some(pending.clone()));
    assert_eq!(published.borrow_and_update().pdf.as_ref(), Some(&pending));

    drop(viewer);
    assert!(published.has_changed().unwrap());
    let retired = published.borrow_and_update();
    assert!(retired.pdf.is_none());
    assert_eq!(retired.folder.as_ref(), Some(&folder));
    drop(retired);

    // A replacement may already have published its first request by the
    // time the old viewer drops. The replacement owns that demand.
    let successor_snapshot = PdfFilesSnapshot {
        generation: snapshot.generation + 1,
        path: FilePath::Utf8("next.pdf".into()),
        ..snapshot.as_ref().clone()
    };
    let old = PdfViewer::new(folder, snapshot, requests, demand.clone());
    let mut successor_visual = Visual::default();
    successor_visual.measure(&successor_snapshot, Some((800, 600)));
    let successor = successor_visual.demand.unwrap();
    demand.send_modify(|current| current.pdf = Some(successor.clone()));
    published.borrow_and_update();
    drop(old);
    assert!(!published.has_changed().unwrap());
    assert_eq!(published.borrow().pdf.as_ref(), Some(&successor));
}
