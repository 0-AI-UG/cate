use std::process::ExitCode;

#[cfg(all(target_os = "macos", feature = "native-ui", feature = "e2e"))]
macro_rules! terminal_ime_probe_module {
    ($location:ident) => {};
}
#[cfg(all(target_os = "macos", feature = "native-ui", feature = "e2e"))]
macro_rules! menu_sample_module {
    () => {};
}

#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod native_ui;

fn main() -> ExitCode {
    #[cfg(unix)]
    if let Some(status) = cate_desktop::run_ssh_askpass_helper() {
        return status;
    }
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    {
        if let Some(status) = native_ui::run_helper() {
            return status;
        }
        match native_ui::run(|_| {}) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("cate-desktop: {error}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(all(target_os = "macos", feature = "native-ui")))]
    {
        eprintln!("cate-desktop: the native desktop requires macOS and the native-ui feature");
        ExitCode::FAILURE
    }
}
