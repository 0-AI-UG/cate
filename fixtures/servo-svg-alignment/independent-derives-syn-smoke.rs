#![cfg(test)]

use arg_enum_proc_macro::ArgEnum;
use interpolate_name::interpolate_test;
use num_traits::{FromPrimitive, ToPrimitive};
use zeroize::{Zeroize, ZeroizeOnDrop};

#[derive(ArgEnum, Debug, PartialEq, Eq)]
enum Filter {
    Fast,
    #[arg_enum(alias = "stable")]
    Safe,
}

#[derive(num_derive::FromPrimitive, num_derive::ToPrimitive, Debug, PartialEq, Eq)]
enum Status {
    Negative = -3,
    Positive = 4,
}

#[derive(num_enum::TryFromPrimitive, num_enum::IntoPrimitive, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Movie {
    #[num_enum(alternatives = [4, 5])]
    Idle = 1,
    Playing = 2,
}

#[derive(Zeroize, ZeroizeOnDrop)]
struct Buffer {
    bytes: [u8; 3],
    #[zeroize(skip)]
    length: usize,
}

static DISPLAY_NAMES: phf::Map<&'static str, u8> = phf::phf_map! {
    "compact" => 3,
    "expanded" => 7,
};

#[test]
fn enum_macros_preserve_aliases_and_numeric_boundary_checks() {
    assert_eq!("STABLE".parse::<Filter>(), Ok(Filter::Safe));
    assert_eq!(Filter::Safe.to_string(), "Safe");
    assert!(Filter::variants().contains(&"stable"));
    assert_eq!(Status::from_i64(-3), Some(Status::Negative));
    assert_eq!(Status::from_i64(3), None);
    assert_eq!(Status::Positive.to_i64(), Some(4));
    assert_eq!(Movie::try_from(5), Ok(Movie::Idle));
    assert!(Movie::try_from(3).is_err());
    assert_eq!(u8::from(Movie::Playing), 2);
}

#[test]
fn lookup_derives_preserve_key_resolution_and_zeroized_fields() {
    assert_eq!(DISPLAY_NAMES.get("expanded"), Some(&7));
    assert_eq!(DISPLAY_NAMES.get("unlisted"), None);
    let mut value = Buffer {
        bytes: [1, 2, 3],
        length: 3,
    };
    value.zeroize();
    assert_eq!(value.bytes, [0; 3]);
    assert_eq!(value.length, 3);
    fn check_drop<T: ZeroizeOnDrop>() {}
    check_drop::<Buffer>();
}

#[test]
fn static_timezone_resolves_the_pinned_database_entry() {
    static ZONE: jiff::tz::TimeZone = jiff_static::get!("America/New_York",);
    assert_eq!(ZONE.iana_name(), Some("America/New_York"));
    let instant: jiff::Timestamp = "2024-07-01T12:00:00Z".parse().unwrap();
    assert_eq!(instant.to_zoned(ZONE.clone()).hour(), 8);
}

#[interpolate_test(eq, 3)]
#[interpolate_test(ne, 5)]
fn interpolated_comparison(expected: usize) {
    let actual = [1, 2].into_iter().sum::<usize>();
    equator::assert!(actual < 6);
    let message = std::panic::catch_unwind(|| equator::assert!(actual == expected));
    assert_eq!(message.is_ok(), expected == 3);
}

// The macros generate these runtime calls. A local observer records their order
// so the test can check the generated guard and notification without RTSan.
extern crate self as rtsan_standalone;

use std::{cell::RefCell, ffi::CStr};

thread_local! {
    static OBSERVED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

fn observe(event: &'static str) {
    OBSERVED.with_borrow_mut(|trace| trace.push(event));
}

pub struct ScopedSanitizeRealtime;

impl Default for ScopedSanitizeRealtime {
    fn default() -> Self {
        observe("enter");
        Self
    }
}

impl Drop for ScopedSanitizeRealtime {
    fn drop(&mut self) {
        observe("exit");
    }
}

pub fn notify_blocking_call(function: &CStr) {
    assert_eq!(function.to_bytes(), b"blocking_body");
    observe("block");
}

#[rtsan_standalone_macros::blocking]
fn blocking_body() {
    observe("body");
}

#[rtsan_standalone_macros::nonblocking]
fn traced_body() {
    blocking_body();
}

#[test]
fn realtime_attributes_preserve_notification_and_guard_order() {
    traced_body();
    OBSERVED.with_borrow(|trace| assert_eq!(trace, &["enter", "block", "body", "exit"]));
}
