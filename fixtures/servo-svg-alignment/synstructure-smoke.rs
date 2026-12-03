extern crate self as js;
extern crate self as malloc_size_of;

use malloc_size_of_derive::MallocSizeOf;
use peek_poke::{PeekPoke, Poke};
use servo_config_macro::ServoPreferences;
use servo_deny_public_fields::DenyPublicFields;
use servo_jstraceable_derive::JSTraceable;

pub struct MallocSizeOfOps;

pub trait MallocSizeOf {
    fn size_of(&self, ops: &mut MallocSizeOfOps) -> usize;
}

pub trait MallocConditionalSizeOf {
    fn conditional_size_of(&self, ops: &mut MallocSizeOfOps) -> usize;
}

impl MallocSizeOf for u8 {
    fn size_of(&self, _: &mut MallocSizeOfOps) -> usize {
        usize::from(*self)
    }
}

impl MallocConditionalSizeOf for u8 {
    fn conditional_size_of(&self, _: &mut MallocSizeOfOps) -> usize {
        usize::from(*self) * 2
    }
}

#[derive(MallocSizeOf, DenyPublicFields)]
struct Heap<T> {
    scalar: T,
    array: [u8; 2],
    #[conditional_malloc_size_of]
    conditional: u8,
    #[ignore_malloc_size_of = "This value has no heap size in the fixture."]
    ignored: u8,
}

#[derive(Clone, Debug, PartialEq)]
struct PrefValue(u8);

impl From<u8> for PrefValue {
    fn from(value: u8) -> Self {
        Self(value)
    }
}

impl From<PrefValue> for u8 {
    fn from(value: PrefValue) -> Self {
        value.0
    }
}

#[derive(ServoPreferences)]
struct Preferences {
    first: u8,
    second: u8,
}

#[derive(PartialEq, Eq, Debug, PeekPoke)]
enum Frame {
    Empty,
    WithBytes(u8, u8),
}

pub mod jsapi {
    pub struct JSTracer(pub Vec<u8>);
}

unsafe trait JSTraceable {
    unsafe fn trace(&self, tracer: *mut jsapi::JSTracer);
}

unsafe impl JSTraceable for u8 {
    unsafe fn trace(&self, tracer: *mut jsapi::JSTracer) {
        // The fixture gives each callback exclusive access to a live tracer.
        unsafe { (*tracer).0.push(*self) };
    }
}

#[derive(JSTraceable)]
struct Trace<T> {
    traced: T,
    #[no_trace = "The fixture keeps this byte outside the GC graph."]
    skipped: u8,
}

#[test]
fn memory_derives_keep_generic_array_conditional_and_ignored_field_semantics() {
    let heap = Heap {
        scalar: 2_u8,
        array: [3, 5],
        conditional: 7,
        ignored: 19,
    };
    assert_eq!(heap.size_of(&mut MallocSizeOfOps), 24);
    assert_eq!(heap.ignored, 19);
}

#[test]
fn preferences_keep_field_names_types_mutations_and_diff() {
    let mut preferences = Preferences {
        first: 1,
        second: 2,
    };
    let previous = Preferences {
        first: 1,
        second: 2,
    };
    assert!(Preferences::exists("first"));
    assert!(!Preferences::exists("absent"));
    assert_eq!(Preferences::type_of("first"), "u8");
    assert_eq!(Preferences::all_fields(), ["first", "second"]);
    preferences.set_value("first", PrefValue(4));
    assert_eq!(preferences.get_value("first"), PrefValue(4));
    assert_eq!(preferences.diff(&previous), [("first", PrefValue(4))]);
}

#[test]
fn peek_poke_preserves_enum_discriminant_payload_and_remaining_bytes() {
    let frame = Frame::WithBytes(5, 13);
    let mut bytes = Vec::new();
    peek_poke::poke_into_vec(&frame, &mut bytes);
    assert_eq!(Frame::max_size(), 3);
    assert_eq!(bytes, [1, 5, 13]);
    bytes.push(21);
    let mut read = Frame::Empty;
    assert_eq!(peek_poke::peek_from_slice(&bytes, &mut read), [21]);
    assert_eq!(read, frame);
}

#[test]
fn js_trace_derive_retains_generic_bound_and_explicit_skip() {
    let mut tracer = jsapi::JSTracer(Vec::new());
    let value = Trace {
        traced: 8_u8,
        skipped: 15,
    };
    // The tracer remains alive and exclusive throughout the derived call.
    unsafe { value.trace(&mut tracer) };
    assert_eq!(tracer.0, [8]);
    assert_eq!(value.skipped, 15);
}
