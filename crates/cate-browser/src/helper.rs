//! What Chromium starts for drawing, scripts and the network. It shuts itself
//! in Chromium's sandbox before it reads anything of a page.
#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use cef::{args::Args, library_loader::LibraryLoader, sandbox::Sandbox, sys};
    use std::{env, process::ExitCode, ptr};

    let args = Args::new();
    let mut sandbox = Sandbox::new();
    sandbox.initialize(args.as_main_args());
    let Ok(program) = env::current_exe() else {
        return ExitCode::FAILURE;
    };
    let library = LibraryLoader::new(&program, true);
    if !library.load() {
        return ExitCode::FAILURE;
    }
    cef::api_hash(sys::CEF_API_VERSION_LAST, 0);
    match cef::execute_process(Some(args.as_main_args()), None, ptr::null_mut()) {
        code @ 0..=255 => ExitCode::from(code as u8),
        _ => ExitCode::FAILURE,
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
