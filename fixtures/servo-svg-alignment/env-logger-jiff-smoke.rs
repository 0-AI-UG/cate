// Include the verified env_logger formatter to test fixed clocks through its
// exact timestamp conversion and formatting code.
#[cfg(test)]
pub use fmt::TimestampPrecision;

#[cfg(test)]
mod fmt {
    #[allow(dead_code)]
    pub struct Formatter;

    #[derive(Copy, Clone)]
    pub enum TimestampPrecision {
        Seconds,
        Millis,
        Micros,
        Nanos,
    }

    #[allow(dead_code)]
    mod humantime {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../env_logger-0.11.12/src/fmt/humantime.rs"
        ));

        #[test]
        fn timestamp_precision_across_unix_epoch() {
            use TimestampPrecision::{Micros, Millis, Nanos, Seconds};
            use std::time::{Duration, UNIX_EPOCH};

            let before = UNIX_EPOCH - Duration::from_nanos(876_543_211);
            let after = UNIX_EPOCH + Duration::from_nanos(123_456_789);
            let cases = [
                (Seconds, "1969-12-31T23:59:59Z", "1970-01-01T00:00:00Z"),
                (
                    Millis,
                    "1969-12-31T23:59:59.123Z",
                    "1970-01-01T00:00:00.123Z",
                ),
                (
                    Micros,
                    "1969-12-31T23:59:59.123456Z",
                    "1970-01-01T00:00:00.123456Z",
                ),
                (
                    Nanos,
                    "1969-12-31T23:59:59.123456789Z",
                    "1970-01-01T00:00:00.123456789Z",
                ),
            ];
            for (precision, expected_before, expected_after) in cases {
                assert_eq!(
                    Timestamp {
                        time: before,
                        precision
                    }
                    .to_string(),
                    expected_before
                );
                assert_eq!(
                    Timestamp {
                        time: after,
                        precision
                    }
                    .to_string(),
                    expected_after
                );
            }
        }
    }
}
