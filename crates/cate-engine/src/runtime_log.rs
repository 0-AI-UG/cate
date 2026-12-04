use rustix::fs::{Mode, OFlags, open, openat, renameat};
use std::{
    fmt::Write as _,
    fs::File,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const ACTIVE: &str = "runtime.log";
const PREVIOUS: &str = "runtime.log.previous";
const ROTATE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "runtime events are info or error so far")
)]
pub(super) enum Severity {
    Debug,
    Info,
    Warn,
    Error,
}

impl Severity {
    fn label(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// One line: `[2026-01-02 03:04:05.006Z] [info] [scope] message`. Control
/// characters in the scope and message are escaped, so a record never spans
/// lines. Callers pass already redacted text.
pub(super) fn format_line(
    time: SystemTime,
    severity: Severity,
    scope: &str,
    message: &str,
) -> String {
    let millis = time.duration_since(UNIX_EPOCH).map_or(0, |elapsed| {
        i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
    });
    let stamp = jiff::Timestamp::from_millisecond(millis)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .strftime("%Y-%m-%d %H:%M:%S%.3fZ");
    let mut line = format!("[{stamp}] [{}]", severity.label());
    if !scope.is_empty() {
        line.push_str(" [");
        escape_into(&mut line, scope);
        line.push(']');
    }
    line.push(' ');
    escape_into(&mut line, message);
    line.push('\n');
    line
}

fn escape_into(line: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '\\' => line.push_str("\\\\"),
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(line, "\\u{{{:x}}}", u32::from(c));
            }
            c => line.push(c),
        }
    }
}

/// The runtime's structured log. Records below the threshold are dropped. A
/// write that would take the open log past its cap rotates it first, so the
/// active file stays under the cap across many writes.
pub(super) struct RuntimeLog {
    directory: File,
    file: File,
    threshold: Severity,
    written: u64,
    limit: u64,
}

impl RuntimeLog {
    /// The caller holds the runtime activity lease while opening the log.
    pub(super) fn open(directory: &Path, threshold: Severity) -> io::Result<Self> {
        Self::open_with_limit(directory, threshold, ROTATE_BYTES)
    }

    fn open_with_limit(directory: &Path, threshold: Severity, limit: u64) -> io::Result<Self> {
        let (directory, file) = open_active(directory, limit)?;
        Ok(Self {
            written: file.metadata()?.len(),
            directory,
            file,
            threshold,
            limit,
        })
    }

    pub(super) fn record(
        &mut self,
        severity: Severity,
        scope: &str,
        message: &str,
    ) -> io::Result<()> {
        if severity < self.threshold {
            return Ok(());
        }
        let line = format_line(SystemTime::now(), severity, scope, message);
        let length = line.len() as u64;
        if self.written > 0 && self.written.saturating_add(length) > self.limit {
            let uid = rustix::process::geteuid().as_raw();
            self.file = rotate(&self.directory, uid)?;
            self.written = 0;
        }
        self.file.write_all(line.as_bytes())?;
        self.written += length;
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn open_log(directory: &Path) -> io::Result<File> {
    open_active(directory, ROTATE_BYTES).map(|(_, file)| file)
}

fn open_active(directory: &Path, limit: u64) -> io::Result<(File, File)> {
    let directory = File::from(open(
        directory,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    let uid = rustix::process::geteuid().as_raw();
    let metadata = directory.metadata()?;
    if metadata.uid() != uid || metadata.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime log directory must be owner-private",
        ));
    }
    if let Some(active) = existing(
        &directory,
        ACTIVE,
        FLAGS | OFlags::WRONLY | OFlags::APPEND,
        uid,
    )? {
        if active.metadata()?.len() < limit {
            return Ok((directory, active));
        }
        let file = rotate(&directory, uid)?;
        return Ok((directory, file));
    }
    let file = create_active(&directory)?;
    Ok((directory, file))
}

const FLAGS: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

/// Replace the previous log with the active one and start a new active log.
fn rotate(directory: &File, uid: u32) -> io::Result<File> {
    existing(directory, PREVIOUS, FLAGS | OFlags::RDONLY, uid)?;
    renameat(directory, ACTIVE, directory, PREVIOUS)?;
    create_active(directory)
}

fn create_active(directory: &File) -> io::Result<File> {
    Ok(File::from(openat(
        directory,
        ACTIVE,
        FLAGS | OFlags::WRONLY | OFlags::APPEND | OFlags::CREATE | OFlags::EXCL,
        Mode::RUSR | Mode::WUSR,
    )?))
}

fn existing(directory: &File, name: &str, flags: OFlags, uid: u32) -> io::Result<Option<File>> {
    let file = match openat(directory, name, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime log must be an owner-private regular file with one link",
        ));
    }
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, io::Write};

    #[test]
    fn runtime_log_appends_below_the_limit_and_rotates_a_full_log() {
        let run = TestRun::new().unwrap();
        let directory = run.root();
        let active = directory.join(ACTIVE);
        let previous = directory.join(PREVIOUS);

        writeln!(open_log(directory).unwrap(), "first").unwrap();
        writeln!(open_log(directory).unwrap(), "second").unwrap();
        assert_eq!(fs::read(&active).unwrap(), b"first\nsecond\n");
        assert!(!previous.exists());

        open_log(directory).unwrap().set_len(ROTATE_BYTES).unwrap();
        writeln!(open_log(directory).unwrap(), "third").unwrap();
        let rotated = fs::read(previous).unwrap();
        assert_eq!(rotated.len() as u64, ROTATE_BYTES);
        assert!(rotated.starts_with(b"first\nsecond\n"));
        assert_eq!(fs::read(active).unwrap(), b"third\n");
    }

    #[test]
    fn a_record_is_one_line_with_time_severity_and_scope() {
        let time = UNIX_EPOCH + std::time::Duration::from_millis(1_767_323_045_006);
        assert_eq!(
            format_line(time, Severity::Info, "runtime", "up 3"),
            "[2026-01-02 03:04:05.006Z] [info] [runtime] up 3\n"
        );
        assert_eq!(
            format_line(time, Severity::Warn, "", "no scope"),
            "[2026-01-02 03:04:05.006Z] [warn] no scope\n"
        );
        let line = format_line(time, Severity::Error, "a\nb", "x\r\ny\\z\u{1b}");
        assert_eq!(line.matches('\n').count(), 1);
        assert!(line.ends_with("[error] [a\\nb] x\\r\\ny\\\\z\\u{1b}\n"));
    }

    #[test]
    fn the_open_log_filters_by_severity_and_caps_across_writes() {
        let run = TestRun::new().unwrap();
        let directory = run.root();
        let mut log = RuntimeLog::open_with_limit(directory, Severity::Info, 200).unwrap();
        log.record(Severity::Debug, "s", "dropped").unwrap();
        log.record(Severity::Info, "s", "first").unwrap();
        let active = fs::read_to_string(directory.join(ACTIVE)).unwrap();
        assert!(active.ends_with("[info] [s] first\n"), "{active}");
        for index in 0..5 {
            let message = format!("line {index} {}", "x".repeat(20));
            log.record(Severity::Warn, "s", &message).unwrap();
            assert!(fs::metadata(directory.join(ACTIVE)).unwrap().len() <= 200);
        }
        let previous = fs::read_to_string(directory.join(PREVIOUS)).unwrap();
        let active = fs::read_to_string(directory.join(ACTIVE)).unwrap();
        assert!(previous.contains("first"));
        assert!(active.ends_with("line 4 xxxxxxxxxxxxxxxxxxxx\n"));
        assert!(!previous.contains("dropped") && !active.contains("dropped"));
        let mode = fs::metadata(directory.join(ACTIVE)).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn independent_logs_keep_their_own_files_and_thresholds() {
        let (first, second) = (TestRun::new().unwrap(), TestRun::new().unwrap());
        let mut errors = RuntimeLog::open(first.root(), Severity::Error).unwrap();
        let mut everything = RuntimeLog::open(second.root(), Severity::Debug).unwrap();
        errors.record(Severity::Warn, "a", "quiet").unwrap();
        everything.record(Severity::Debug, "b", "loud").unwrap();
        errors.record(Severity::Error, "a", "broken").unwrap();
        let first = fs::read_to_string(first.root().join(ACTIVE)).unwrap();
        let second = fs::read_to_string(second.root().join(ACTIVE)).unwrap();
        assert_eq!(first.lines().count(), 1);
        assert!(first.ends_with("[error] [a] broken\n"));
        assert_eq!(second.lines().count(), 1);
        assert!(second.ends_with("[debug] [b] loud\n"));
    }

    #[test]
    fn a_runtime_log_keeps_the_parent_and_child_scopes_on_successive_records() {
        let run = TestRun::new().unwrap();
        let mut log = RuntimeLog::open(run.root(), Severity::Info).unwrap();
        log.record(Severity::Warn, "state", "x y").unwrap();
        log.record(Severity::Error, "state:file", "boom").unwrap();

        let records = fs::read_to_string(run.root().join(ACTIVE)).unwrap();
        let scopes = records
            .lines()
            .map(|line| line.split_once("] ").unwrap().1)
            .collect::<Vec<_>>();
        assert_eq!(scopes, ["[warn] [state] x y", "[error] [state:file] boom"]);
    }
}
