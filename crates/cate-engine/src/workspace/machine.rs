//! The machine this runtime runs on, as clients name it and word its choices.

use cate_protocol::runtime_rpc::RuntimeMachine;
use std::{ffi::OsString, path::Path};

pub(crate) fn this_machine() -> RuntimeMachine {
    let system = rustix::system::uname();
    let sleeps = cfg!(target_os = "macos")
        || cfg!(target_os = "linux")
            && linux_sleeps(
                |name| std::env::var_os(name),
                Path::new("/sys/class/power_supply"),
            );
    RuntimeMachine::new(system.nodename().to_str().unwrap_or_default(), sleeps)
}

/// Linux sleeps on its own with a battery, under a graphical session and under
/// WSL, whose Windows host sleeps. Any other is a server.
fn linux_sleeps(env: impl Fn(&str) -> Option<OsString>, supplies: &Path) -> bool {
    ["WSL_DISTRO_NAME", "DISPLAY", "WAYLAND_DISPLAY"]
        .into_iter()
        .any(|name| env(name).is_some_and(|value| !value.is_empty()))
        || std::fs::read_dir(supplies).is_ok_and(|supplies| {
            supplies.flatten().any(|supply| {
                std::fs::read_to_string(supply.path().join("type"))
                    .is_ok_and(|kind| kind.trim() == "Battery")
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn linux_sleeps_with_a_session_a_battery_or_under_wsl_and_not_as_a_server() {
        let run = TestRun::new().unwrap();
        let supplies = run.root().join("power_supply");
        let sleeps = |set: Option<&str>| {
            linux_sleeps(
                |name| (Some(name) == set).then(|| "value".into()),
                &supplies,
            )
        };
        assert!(!sleeps(None), "no power supplies at all");
        for name in ["WSL_DISTRO_NAME", "DISPLAY", "WAYLAND_DISPLAY"] {
            assert!(sleeps(Some(name)), "{name}");
        }
        let supply = |name: &str, kind: &str| {
            let supply = supplies.join(name);
            std::fs::create_dir_all(&supply).unwrap();
            std::fs::write(supply.join("type"), kind).unwrap();
        };
        supply("AC", "Mains\n");
        assert!(!sleeps(None), "mains power only");
        supply("BAT0", "Battery\n");
        assert!(sleeps(None));
    }
}
