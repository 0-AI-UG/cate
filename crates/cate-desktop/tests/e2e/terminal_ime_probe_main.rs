#[cfg(target_os = "macos")]
macro_rules! menu_sample_module {
    () => {};
}
#[cfg(target_os = "macos")]
macro_rules! terminal_ime_probe_module {
    (entry) => {
        pub(crate) use canvas::terminal_ime_probe::run as run_terminal_ime_probe;
    };
    (canvas) => {
        #[path = "../../tests/e2e/terminal_ime_probe.rs"]
        pub(crate) mod terminal_ime_probe;
    };
}

// Include the production views without giving the shipped entry point a probe.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
#[path = "../../src/native_ui/mod.rs"]
mod native_ui;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    {
        match native_ui::run_terminal_ime_probe() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("terminal IME probe: {error}");
                std::process::ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        eprintln!("terminal IME probe requires macOS");
        std::process::ExitCode::FAILURE
    }
}
