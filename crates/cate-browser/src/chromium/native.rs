//! The macOS side of the host: its application, its own pasteboard and the
//! pictures it hands to the desktop.
#![allow(unsafe_code)]

use std::{
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{self, NonNull},
};

#[repr(C)]
struct NativePictures {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn cate_host_signed_by_a_team() -> bool;
    fn cate_host_language(name: *mut c_char, capacity: usize) -> bool;
    fn cate_host_prepare();
    fn cate_host_pasteboard_read(text: *mut u8, capacity: usize) -> i64;
    fn cate_host_pasteboard_write(text: *const u8, length: usize);
    fn cate_host_pasteboard_files(paths: *const u8, length: usize);
    fn cate_host_pasteboard_picture(path: *const u8, length: usize);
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
    #[cfg(test)]
    fn cate_host_pictures_newest(pictures: *const NativePictures) -> *mut c_void;
    fn cate_host_pictures_publish(pictures: *mut NativePictures, sequence: u64) -> bool;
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

    pub(super) fn lend_files(self, paths: &[PathBuf]) {
        let paths = paths
            .iter()
            .map(|path| path.as_os_str().as_bytes())
            .collect::<Vec<_>>()
            .join(&0);
        // SAFETY: The paths are readable for their length during this call.
        unsafe { cate_host_pasteboard_files(paths.as_ptr(), paths.len()) };
    }

    pub(super) fn lend_picture(self, path: &Path) {
        let path = path.as_os_str().as_bytes();
        // SAFETY: The path is readable for its length during this call.
        unsafe { cate_host_pasteboard_picture(path.as_ptr(), path.len()) };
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

/// The person's first language, such as `de-DE`.
pub(super) fn language() -> Option<String> {
    let mut name = [0; 64];
    // SAFETY: The buffer has that many bytes, and success ends it with a zero.
    let known = unsafe { cate_host_language(name.as_mut_ptr(), name.len()) };
    let name = known.then(|| unsafe { CStr::from_ptr(name.as_ptr()) })?;
    name.to_str().ok().map(Into::into)
}

/// Whether this program has a valid signature of a developer.
pub(super) fn signed_by_a_team() -> bool {
    // SAFETY: No conditions; the answer never changes.
    unsafe { cate_host_signed_by_a_team() }
}

impl Pictures {
    #[cfg(test)]
    pub(super) fn empty() -> Self {
        // SAFETY: Success transfers one owned object.
        Self(NonNull::new(unsafe { cate_host_pictures_create() }).expect("room for pictures"))
    }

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
}

impl Drop for Pictures {
    fn drop(&mut self) {
        // SAFETY: This is the only owner.
        unsafe { cate_host_pictures_destroy(self.0.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "IOSurface", kind = "framework")]
    unsafe extern "C" {
        fn IOSurfaceIncrementUseCount(surface: *mut c_void);
        fn IOSurfaceDecrementUseCount(surface: *mut c_void);
        fn IOSurfaceLock(surface: *mut c_void, options: u32, seed: *mut u32) -> i32;
        fn IOSurfaceUnlock(surface: *mut c_void, options: u32, seed: *mut u32) -> i32;
        fn IOSurfaceGetBaseAddress(surface: *mut c_void) -> *mut u8;
        fn IOSurfaceCreate(form: *const c_void) -> *mut c_void;
        static kIOSurfaceWidth: *const c_void;
        static kIOSurfaceHeight: *const c_void;
        static kIOSurfaceBytesPerElement: *const c_void;
        static kIOSurfacePixelFormat: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFNumberCreate(allocator: *const c_void, kind: isize, value: *const i32) -> *mut c_void;
        fn CFDictionaryCreateMutable(
            allocator: *const c_void,
            capacity: isize,
            keys: *const c_void,
            values: *const c_void,
        ) -> *mut c_void;
        fn CFDictionarySetValue(form: *mut c_void, key: *const c_void, value: *const c_void);
    }

    /// Stands for the surface Chromium lends.
    fn surface(size: i32) -> *mut c_void {
        const SINT32: isize = 3;
        // SAFETY: Each number is copied, and what is made here stays for the
        // short life of the test process.
        unsafe {
            let form = CFDictionaryCreateMutable(ptr::null(), 0, ptr::null(), ptr::null());
            for (key, value) in [
                (kIOSurfaceWidth, size),
                (kIOSurfaceHeight, size),
                (kIOSurfaceBytesPerElement, 4),
                (kIOSurfacePixelFormat, i32::from_be_bytes(*b"BGRA")),
            ] {
                let number = CFNumberCreate(ptr::null(), SINT32, &raw const value);
                CFDictionarySetValue(form, key, number);
            }
            let surface = IOSurfaceCreate(form);
            assert!(!surface.is_null());
            surface
        }
    }

    fn pixel(surface: *mut c_void, write: Option<u8>) -> u8 {
        // SAFETY: The surface is alive, and locked while its memory is used.
        unsafe {
            assert_eq!(IOSurfaceLock(surface, 0, ptr::null_mut()), 0);
            let memory = IOSurfaceGetBaseAddress(surface);
            if let Some(value) = write {
                memory.write(value);
            }
            let value = memory.read();
            IOSurfaceUnlock(surface, 0, ptr::null_mut());
            value
        }
    }

    #[test]
    fn a_picture_the_desktop_shows_stays_while_the_page_draws_on() {
        let newest =
            |pictures: &Pictures| unsafe { cate_host_pictures_newest(pictures.0.as_ptr()) };
        let lent = surface(8);
        let mut page = Pictures::empty();
        let mut shown = Vec::new();
        for value in 1..=3 {
            pixel(lent, Some(value));
            assert!(page.copy(lent, 8, 8));
            let surface = newest(&page);
            // As the desktop does with a picture it draws.
            unsafe { IOSurfaceIncrementUseCount(surface) };
            shown.push((surface, value));
        }
        for value in 10..30 {
            pixel(lent, Some(value));
            assert!(page.copy(lent, 8, 8));
            assert_eq!(pixel(newest(&page), None), value);
            for (surface, value) in &shown {
                assert_eq!(pixel(*surface, None), *value);
            }
        }
        for (surface, _) in shown {
            unsafe { IOSurfaceDecrementUseCount(surface) };
        }
    }
}
