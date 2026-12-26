//! Running with the lid closed (Electron `lidKeepers.ts`). macOS has one
//! switch, `pmset disablesleep`. It needs an administrator and outlives the
//! process that set it, and a restart. So the keeper runs as root, started
//! through the password prompt of macOS, for as long as a token process of
//! ours lives: ending it needs no second prompt. Keepers mark themselves in a
//! folder only root writes, so the last of several turns sleep on again, and
//! sleep that a power cut left off is noticed.
//!
//! What runs as root is `KEEPER` or `restore_command`, both fixed text. The
//! only value that goes into them is the number of the token process.

use std::{
    io,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    time::{Instant, sleep},
};

const LOW_BATTERY: u32 = 20;
const MARKER: &str = "cate-lid.";
/// How long the keeper has to turn sleep off after the prompt.
const STARTS_WITHIN: Duration = Duration::from_secs(5);

/// Run as root by `sh -c KEEPER cate-lid <token pid> <markers folder>
/// <seconds between checks>`. Electron's `MAC_KEEPER`.
const KEEPER: &str = r#"
token=$1; dir=$2; every=$3
others() {
  for f in "$dir"/cate-lid.*; do
    p=${f##*.}
    [ "$p" != "$$" ] && ps -p "$p" -o command= 2>/dev/null | grep -q cate-lid && return 0
  done
  return 1
}
low() {
  b=$(pmset -g batt)
  case "$b" in *"Battery Power"*) ;; *) return 1 ;; esac
  n=$(printf '%s\n' "$b" | sed -n 's/.*[^0-9]\([0-9][0-9]*\)%.*/\1/p' | head -n 1)
  [ -n "$n" ] && [ "$n" -lt 20 ]
}
end() {
  trap - EXIT
  if others; then rm -f "$dir/cate-lid.$$"
  else pmset -a disablesleep 0; rm -f "$dir"/cate-lid.*
  fi
}
kill -0 "$token" 2>/dev/null || exit 0
trap '' HUP
trap end EXIT
trap 'exit 0' TERM INT
: > "$dir/cate-lid.$$"
pmset -a disablesleep 1
while kill -0 "$token" 2>/dev/null; do
  if low; then kill "$token"; break; fi
  sleep "$every"
done
"#;

const ASK_TO_KEEP: &str = "Cate wants to keep this Mac running while its lid is closed.";
const ASK_TO_RESTORE: &str = "Cate wants to let this Mac sleep again when its lid is closed.";

/// The system programs this uses. A test gives stand-ins for every one.
#[derive(Debug, Clone)]
pub(crate) struct LidTools {
    pub ioreg: PathBuf,
    pub pmset: PathBuf,
    pub ps: PathBuf,
    pub osascript: PathBuf,
    pub caffeinate: PathBuf,
    /// Where keepers mark themselves; only root writes the real one.
    pub markers: PathBuf,
}

/// Whether `data_root` is the data of the account whose home is `home`.
fn serves_the_account(data_root: &Path, home: &Path) -> bool {
    let own = home.join(".cate/native").canonicalize();
    own.is_ok_and(|own| data_root.canonicalize().is_ok_and(|root| root == own))
}

impl LidTools {
    /// The Mac's own, for the engine that serves the account's own data: the
    /// one the person's app starts. Every app and engine under test has a
    /// data root of its own, so none can show the password prompt or change
    /// `pmset`. The system is asked for the account's home, as a test may
    /// set `HOME`.
    pub(crate) fn system(data_root: &Path) -> Option<Self> {
        if !cfg!(target_os = "macos") || cfg!(test) {
            return None;
        }
        let account = nix::unistd::User::from_uid(nix::unistd::Uid::current()).ok()??;
        serves_the_account(data_root, &account.dir).then(|| Self {
            ioreg: "/usr/sbin/ioreg".into(),
            pmset: "/usr/bin/pmset".into(),
            ps: "/bin/ps".into(),
            osascript: "/usr/bin/osascript".into(),
            caffeinate: "/usr/bin/caffeinate".into(),
            markers: "/var/db".into(),
        })
    }

    /// None when the machine has no lid, else whether a restart left it not
    /// sleeping with no keeper to end that.
    pub(super) async fn detect(&self) -> Option<bool> {
        let lid = output(&self.ioreg, &["-r", "-k", "AppleClamshellState", "-d", "1"])
            .await
            .ok()?;
        lid.contains("AppleClamshellState").then_some(())?;
        Some(
            !self.marked().is_empty()
                && self.sleep_disabled().await.unwrap_or(false)
                && !self.keeper_runs().await,
        )
    }

    /// A keeper's token, which holds until it is dropped. None when the person
    /// said no to the prompt. Dropping the future ends the prompt.
    pub(super) async fn start(&self) -> Result<Option<Child>, String> {
        if self.battery_low().await? {
            return Err(format!(
                "The battery is below {LOW_BATTERY}%. Connect power first."
            ));
        }
        // Somebody turned sleep off by hand: not ours to turn on again.
        if self.marked().is_empty() && self.sleep_disabled().await? {
            return Err(
                "This Mac already runs with its lid closed: sleep was turned off with pmset."
                    .into(),
            );
        }
        let failed = || "macOS did not turn sleep off.".to_owned();
        let mut token = Command::new(&self.caffeinate)
            .args(["-i", "-w", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| failed())?;
        let pid = token.id().ok_or_else(failed)?;
        let markers = self.markers.to_str().ok_or_else(failed)?;
        let keeper = format!(
            "/bin/sh -c {} cate-lid {pid} {markers} 5 >/dev/null 2>&1 &",
            quoted(KEEPER)
        );
        if !self.as_administrator(&keeper, ASK_TO_KEEP).await? {
            return Ok(None);
        }
        let deadline = Instant::now() + STARTS_WITHIN;
        while !self.sleep_disabled().await? {
            if Instant::now() > deadline || !matches!(token.try_wait(), Ok(None)) {
                return Err(failed());
            }
            sleep(Duration::from_millis(200)).await;
        }
        Ok(Some(token))
    }

    /// Lets the Mac sleep again after a restart left it off. False when the
    /// person said no.
    pub(super) async fn restore(&self) -> Result<bool, String> {
        // Another keeper turns sleep on again itself.
        if self.keeper_runs().await {
            return Ok(true);
        }
        self.as_administrator(&self.restore_command(), ASK_TO_RESTORE)
            .await
    }

    fn restore_command(&self) -> String {
        let markers = self.markers.display();
        format!("/usr/bin/pmset -a disablesleep 0 && /bin/rm -f {markers}/{MARKER}*")
    }

    /// Runs a shell command as root after the password prompt of macOS. False
    /// when the person said no.
    async fn as_administrator(&self, command: &str, prompt: &str) -> Result<bool, String> {
        let ran = Command::new(&self.osascript)
            .args(["-e", "on run argv", "-e"])
            .arg(
                "do shell script (item 1 of argv) with prompt (item 2 of argv) \
                 with administrator privileges",
            )
            .args(["-e", "end run", command, prompt])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await;
        match ran {
            Ok(Output { status, .. }) if status.success() => Ok(true),
            // -128 is "User canceled".
            Ok(Output { stderr, .. }) if String::from_utf8_lossy(&stderr).contains("-128") => {
                Ok(false)
            }
            _ => {
                Err("macOS did not allow the change. It needs an administrator of this Mac.".into())
            }
        }
    }

    async fn sleep_disabled(&self) -> Result<bool, String> {
        let settings = output(&self.pmset, &["-g"])
            .await
            .map_err(|_| "Could not read the power settings of this Mac.".to_owned())?;
        Ok(settings.lines().any(|line| {
            let mut words = line.split_whitespace();
            words.next() == Some("SleepDisabled") && words.next() == Some("1")
        }))
    }

    async fn battery_low(&self) -> Result<bool, String> {
        let battery = output(&self.pmset, &["-g", "batt"])
            .await
            .map_err(|_| "Could not read the battery of this Mac.".to_owned())?;
        let percent = battery.split('%').next().and_then(|before| {
            let digits = before.len() - before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            before[before.len() - digits..].parse::<u32>().ok()
        });
        Ok(battery.contains("Battery Power") && percent.is_some_and(|n| n < LOW_BATTERY))
    }

    fn marked(&self) -> Vec<String> {
        std::fs::read_dir(&self.markers)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter_map(|name| name.strip_prefix(MARKER).map(str::to_owned))
            .collect()
    }

    async fn keeper_runs(&self) -> bool {
        for pid in self.marked() {
            let command = output(&self.ps, &["-p", &pid, "-o", "command="]).await;
            if command.is_ok_and(|command| command.contains("cate-lid")) {
                return true;
            }
        }
        false
    }
}

async fn output(program: &std::path::Path, arguments: &[&str]) -> io::Result<String> {
    let ran = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !ran.status.success() {
        return Err(io::Error::other("the program failed"));
    }
    Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) mod tests;
