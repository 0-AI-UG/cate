#[diplomat::bridge]
mod ffi {
    #[diplomat::opaque]
    pub struct Counter(i32);

    impl Counter {
        pub fn new(value: i32) -> Box<Counter> {
            Box::new(Self(value))
        }

        pub fn add(&mut self, delta: i32) {
            self.0 += delta;
        }

        pub fn apply(&self, callback: impl Fn(i32) -> i32) -> i32 {
            callback(self.0)
        }
    }
}

unsafe extern "C" {
    #[link_name = "Counter_add"]
    fn bridge_add(counter: &mut ffi::Counter, delta: i32);
}

#[test]
fn diplomat_bridge_preserves_borrowed_receiver_and_callback() {
    let mut counter = ffi::Counter::new(10);
    // This declaration matches the generated C wrapper and the receiver is live.
    unsafe { bridge_add(&mut counter, 5) };
    assert_eq!(counter.apply(|value| value * 2), 30);
}

#[test]
fn jni_signature_and_modified_utf8_are_exact() {
    const SIGNATURE: &str = jni::jni_sig_str!((count: jint, ref_arg: java.lang.String) -> void);
    assert_eq!(SIGNATURE, "(ILjava/lang/String;)V");
    assert_eq!(
        jni::jni_cstr!("a\0😀").to_bytes(),
        b"a\xc0\x80\xed\xa0\xbd\xed\xb8\x80"
    );
}

#[test]
fn jni_sys_preserves_function_table_slots_across_versions() {
    use jni::sys::{JNINativeInterface__1_1, JNINativeInterface__1_2};
    use std::mem::{offset_of, size_of};

    let slot = size_of::<*mut std::ffi::c_void>();
    assert_eq!(offset_of!(JNINativeInterface__1_1, GetVersion), 4 * slot);
    assert_eq!(offset_of!(JNINativeInterface__1_2, GetVersion), 4 * slot);
    assert_eq!(offset_of!(JNINativeInterface__1_1, FindClass), 6 * slot);
    assert_eq!(offset_of!(JNINativeInterface__1_2, FindClass), 6 * slot);
}
