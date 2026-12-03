include!("generated.rs");

#[test]
fn emitted_macro_and_bitfields_keep_their_c_layout() {
    assert_eq!(SERVO_PROBE_MACRO, 47);
    assert_eq!(std::mem::size_of::<ServoProbe>(), 20);
    assert_eq!(std::mem::offset_of!(ServoProbe, prefix), 0);
    assert_eq!(std::mem::offset_of!(ServoProbe, bridge), 8);
    assert_eq!(std::mem::offset_of!(ServoProbe, suffix), 16);
    let mut probe = ServoProbe {
        prefix: 0xaa,
        bridge: 0xbb,
        suffix: 0xcc,
        ..ServoProbe::default()
    };
    probe.set_first(5);
    probe.set_second(29);
    probe.set_third(51);
    assert_eq!((probe.first(), probe.second(), probe.third()), (5, 29, 51));
    assert_eq!(
        (probe.prefix, probe.bridge, probe.suffix),
        (0xaa, 0xbb, 0xcc)
    );
}
