use cate_model::Point;

#[test]
fn finite_geometry_survives_json_round_trip_without_changing_operation_identity() {
    let mut seed = 0x51ab_739e_821d_402fu64;
    for _ in 0..4096 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let x = f64::from_bits(seed);
        if !x.is_finite() {
            continue;
        }
        let encoded = serde_json::to_string(&Point { x, y: 0.0 }).unwrap();
        let decoded: Point = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            decoded.x.to_bits(),
            x.to_bits(),
            "geometry drift for {encoded}"
        );
    }
}
