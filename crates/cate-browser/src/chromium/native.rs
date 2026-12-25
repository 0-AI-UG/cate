//! The macOS side of the host: its application, its own pasteboard and the
//! pictures it hands to the desktop.
#![allow(unsafe_code)]

use std::{
    ffi::c_void,
    marker::PhantomData,
    ptr::{self, NonNull},
};

#[repr(C)]
struct NativePictures {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn cate_host_prepare();
    fn cate_host_pasteboard_read(text: *mut u8, capacity: usize) -> i64;
    fn cate_host_pasteboard_write(text: *const u8, length: usize);
    fn cate_host_pasteboard_changes() -> i64;
    fn cate_host_pictures_create() -> *mut NativePictures;
    fn cate_host_pictures_destroy(pictures: *mut NativePictures);
    fn cate_host_pictures_copy(
        pictures: *mut NativePictures,
        source: *mut c_void,
        width: u32,
        height: u32,
    ) -> bool;
    fn cate_host_pictures_cover(
        pictures: *mut NativePictures,
        above: *const NativePictures,
        x: i32,
        y: i32,
    );
    fn cate_host_pictures_publish(pictures: *mut NativePictures, sequence: u64) -> bool;
    fn cate_host_pictures_release(pictures: *mut NativePictures);
}

/// Exists only on the main thread, once the application is prepared.
#[derive(Clone, Copy)]
pub(super) struct Host(PhantomData<*mut ()>);

impl Host {
    /// Call once, on the main thread.
    pub(super) fn prepare() -> Self {
        // SAFETY: The caller is the main thread, before any other AppKit use.
        unsafe { cate_host_prepare() };
        Self(PhantomData)
    }

    pub(super) fn pasteboard(self) -> Option<String> {
        // SAFETY: A null buffer of no size only asks for the length.
        let length = unsafe { cate_host_pasteboard_read(ptr::null_mut(), 0) };
        let mut text = vec![0; usize::try_from(length).ok()?];
        // SAFETY: The buffer is writable for exactly its length.
        let again = unsafe { cate_host_pasteboard_read(text.as_mut_ptr(), text.len()) };
        (again == length).then(|| String::from_utf8_lossy(&text).into_owned())
    }

    pub(super) fn set_pasteboard(self, text: Option<&str>) {
        let (text, length) = text.map_or((ptr::null(), 0), |text| (text.as_ptr(), text.len()));
        // SAFETY: The text is readable for its length during this call.
        unsafe { cate_host_pasteboard_write(text, length) };
    }

    pub(super) fn pasteboard_changes(self) -> i64 {
        // SAFETY: This handle proves the main thread.
        unsafe { cate_host_pasteboard_changes() }
    }

    pub(super) fn pictures(self) -> Option<Pictures> {
        // SAFETY: Success transfers one owned object.
        NonNull::new(unsafe { cate_host_pictures_create() }).map(Pictures)
    }
}

/// The pictures of one page. Not `Send`, as it stays on the main thread.
pub(super) struct Pictures(NonNull<NativePictures>);

impl Pictures {
    /// `surface` is the IOSurface Chromium lends for the time of a callback.
    pub(super) fn copy(&mut self, surface: *mut c_void, width: u32, height: u32) -> bool {
        // SAFETY: Chromium keeps the surface alive during its callback, and
        // the copy is complete when this returns.
        unsafe { cate_host_pictures_copy(self.0.as_ptr(), surface, width, height) }
    }

    /// Puts the newest picture of `above` on the newest of these.
    pub(super) fn cover(&mut self, above: &Self, x: i32, y: i32) {
        // SAFETY: Both are live objects, and two different ones.
        unsafe { cate_host_pictures_cover(self.0.as_ptr(), above.0.as_ptr(), x, y) };
    }

    pub(super) fn publish(&mut self, sequence: u64) -> bool {
        // SAFETY: This owns the live object.
        unsafe { cate_host_pictures_publish(self.0.as_ptr(), sequence) }
    }

    pub(super) fn release(&mut self) {
        // SAFETY: This owns the live object.
        unsafe { cate_host_pictures_release(self.0.as_ptr()) };
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        // SAFETY: This is the only owner.
        unsafe { cate_host_pictures_destroy(self.0.as_ptr()) };
    }
}
