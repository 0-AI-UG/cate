fn main() {
    let bindings = bindgen::builder()
        .header_contents(
            "servo_probe.h",
            r#"
#include "servo_probe_args.h"

#if !defined(SERVO_PROBE_INPUT) || (SERVO_PROBE_OFFSET + (SERVO_PROBE_INPUT << 2)) != 47
#error Expected the quoted include path and macro arguments
#endif

#define SERVO_PROBE_MACRO (11 + (9 << 2))

typedef struct ServoProbe {
    unsigned int prefix;
    unsigned int first : 3;
    unsigned int second : 5;
    unsigned int bridge;
    unsigned int third : 6;
    unsigned int suffix;
} ServoProbe;
"#,
        )
        .allowlist_item("ServoProbe|SERVO_PROBE_MACRO")
        .derive_default(true)
        .formatter(bindgen::Formatter::None)
        .generate()
        .expect("generate bindings with environment-provided Clang arguments");
    print!("{bindings}");
}
