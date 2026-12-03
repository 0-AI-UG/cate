use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=CATE_BUILD_ID");
    let build = match env::var("CATE_BUILD_ID") {
        Ok(build) => build,
        Err(env::VarError::NotPresent) => String::new(),
        Err(env::VarError::NotUnicode(_)) => panic!("CATE_BUILD_ID must be ASCII"),
    };
    assert!(
        build.is_empty()
            || (build.len() <= 80
                && build.as_bytes()[0].is_ascii_alphanumeric()
                && build
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))),
        "CATE_BUILD_ID must be a safe identifier of at most 80 ASCII bytes"
    );
    println!("cargo:rustc-env=CATE_COMPILED_BUILD_ID={build}");
    println!(
        "cargo:rustc-env=CATE_COMPILED_TARGET={}",
        env::var("TARGET").expect("Cargo target")
    );
}
