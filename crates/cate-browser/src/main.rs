use cate_protocol::browser_host::{
    BootstrapStatus, QUERY_RENDERER, RECORD_BYTES, RendererStatus, bootstrap_reply,
};
use std::{
    env,
    io::{self, IsTerminal, Read, Write},
    path::Path,
    process::ExitCode,
};

#[cfg(unix)]
mod diagram;
#[cfg(unix)]
#[allow(unexpected_cfgs)]
#[path = "servo/page_dial.rs"]
mod page_dial;
#[cfg(unix)]
#[allow(unexpected_cfgs)]
mod pdf;
#[cfg(unix)]
#[allow(unexpected_cfgs)]
#[path = "servo/host.rs"]
mod servo_host;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SurfaceMode {
    Disabled,
    #[cfg(unix)]
    Probe,
    #[cfg(unix)]
    Pages(page_dial::Endpoint),
}

fn control<T, I: Read, O: Write>(
    mut input: I,
    mut output: O,
    renderer: RendererStatus,
    acquire: impl FnOnce() -> io::Result<T>,
    mut extension: impl FnMut(&mut T, u8, &mut I, &mut O) -> io::Result<()>,
) -> io::Result<()> {
    let mut opening = [0; RECORD_BYTES];
    input.read_exact(&mut opening)?;
    let accepted = bootstrap_reply(opening, BootstrapStatus::Accepted).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid browser control bootstrap",
        )
    })?;
    let mut profile = match acquire() {
        Ok(profile) => profile,
        Err(error) => {
            let status = if error.kind() == io::ErrorKind::WouldBlock {
                BootstrapStatus::ProfileBusy
            } else {
                BootstrapStatus::ProfileUnavailable
            };
            output.write_all(&bootstrap_reply(opening, status).expect("validated bootstrap"))?;
            output.flush()?;
            return Err(error);
        }
    };
    output.write_all(&accepted)?;
    output.flush()?;
    // EOF is the launcher releasing its host. Page operations require Servo.
    let mut request = [0];
    while input.read(&mut request)? != 0 {
        if request[0] == QUERY_RENDERER {
            output.write_all(&[renderer.encode()])?;
        } else {
            extension(&mut profile, request[0], &mut input, &mut output)?;
        }
        output.flush()?;
    }
    Ok(())
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "browser page operations require Servo or an explicit resource mode",
    )
}

#[cfg(unix)]
fn run(
    input: impl Read,
    output: impl Write,
    profile: &Path,
    pdf_stage: Option<&Path>,
    diagram_stage: Option<&Path>,
    surfaces: SurfaceMode,
) -> io::Result<()> {
    use std::{cell::RefCell, rc::Rc};

    control(
        input,
        output,
        if matches!(surfaces, SurfaceMode::Pages(_))
            && servo_host::supports_document_titles()
            && pdf_stage.is_some()
        {
            RendererStatus::PagePdfEvents
        } else if matches!(surfaces, SurfaceMode::Pages(_))
            && servo_host::supports_document_titles()
        {
            RendererStatus::PageEvents
        } else if matches!(surfaces, SurfaceMode::Pages(_)) {
            RendererStatus::PageKeyboard
        } else {
            RendererStatus::Unavailable
        },
        || {
            let lock = lock_profile(profile)?;
            let resources = pdf_stage
                .map(|stage| pdf::PdfResources::open(profile, stage))
                .transpose()?
                .map(|resources| Rc::new(RefCell::new(resources)));
            let diagrams = diagram_stage
                .map(diagram::DiagramResources::open)
                .transpose()?;
            let probe = servo_host::Transfer::for_mode(surfaces, resources.clone());
            // Tuple fields drop in order. Servo shuts down while the profile is still locked.
            Ok((probe, resources, diagrams, lock))
        },
        |(probe, resources, diagrams, _), opcode, input, output| {
            use cate_protocol::browser_host::{CLOSE_DIAGRAM, OPEN_DIAGRAM, READ_DIAGRAM_RESOURCE};
            if servo_host::Transfer::handles(surfaces, opcode) {
                probe.control(profile, opcode, input, output)
            } else if matches!(opcode, OPEN_DIAGRAM | READ_DIAGRAM_RESOURCE | CLOSE_DIAGRAM) {
                diagrams
                    .as_mut()
                    .ok_or_else(unsupported)?
                    .control(opcode, input, output)
            } else {
                resources
                    .as_ref()
                    .ok_or_else(unsupported)?
                    .borrow_mut()
                    .control(opcode, input, output)?;
                if opcode == cate_protocol::browser_host::CLOSE_PDF {
                    probe.retire_closed_pdf();
                }
                Ok(())
            }
        },
    )
}

#[cfg(not(unix))]
fn run(
    input: impl Read,
    output: impl Write,
    _: &Path,
    _: Option<&Path>,
    _: Option<&Path>,
    _: SurfaceMode,
) -> io::Result<()> {
    control(
        input,
        output,
        RendererStatus::Unavailable,
        || -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native browser profile ownership unavailable",
            ))
        },
        |_, _, _, _| Err(unsupported()),
    )
}

/// The descriptor of the launcher's stream once standard output is free.
const STREAM: &str = "CATE_BROWSER_HOST_STREAM";

/// The launcher's stream, out of the reach of pages. Servo prints to standard
/// output, with text of a page for `alert()` or an invalid form field. So the
/// host starts itself again with its error output in that place.
#[cfg(unix)]
fn private_stream() -> io::Result<std::fs::File> {
    use rustix::io::{FdFlags, fcntl_setfd};
    use std::os::{
        fd::{AsFd, AsRawFd},
        unix::process::CommandExt,
    };

    if let Some(stream) = env::var_os(STREAM) {
        let stream: u32 = stream
            .to_str()
            .and_then(|stream| stream.parse().ok())
            .ok_or(io::ErrorKind::InvalidInput)?;
        return std::fs::File::options()
            .write(true)
            .open(format!("/dev/fd/{stream}"));
    }
    let stream = io::stdout().as_fd().try_clone_to_owned()?;
    fcntl_setfd(&stream, FdFlags::empty())?;
    let log = io::stderr().as_fd().try_clone_to_owned()?;
    Err(std::process::Command::new(env::current_exe()?)
        .args(env::args_os().skip(1))
        .env(STREAM, stream.as_raw_fd().to_string())
        .stdout(log)
        .exec())
}

#[cfg(unix)]
fn lock_profile(path: &Path) -> io::Result<cate_foundation::PrivateFileLock> {
    use cate_foundation::{FileLockMode, PrivateFileLock, retry_file_lock};
    use std::time::Duration;

    let lock = path.join("host.lock");
    retry_file_lock(Duration::from_millis(250), || {
        PrivateFileLock::try_acquire(&lock, FileLockMode::Exclusive)
    })
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    // Test-only renderer probes exist only in hosts built with `servo-test-probes`;
    // release hosts reject both probe modes as unknown options.
    #[cfg(unix)]
    #[allow(unexpected_cfgs)]
    if cfg!(feature = "servo-test-probes")
        && first.as_deref() == Some(std::ffi::OsStr::new("--servo-frame-probe"))
    {
        return match servo_host::run(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("cate-browser-host: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let (input, output) = (io::stdin(), io::stdout());
    let moved = env::var_os(STREAM).is_some();
    if input.is_terminal() || !moved && output.is_terminal() {
        eprintln!("cate-browser-host: private launcher pipes are required");
        return ExitCode::FAILURE;
    }
    let profile = match (first, args.next()) {
        (Some(flag), Some(profile)) if flag == "--profile" && Path::new(&profile).is_absolute() => {
            profile
        }
        _ => {
            eprintln!(
                "cate-browser-host: --profile requires an explicit absolute private directory"
            );
            return ExitCode::FAILURE;
        }
    };
    let (mut pdf_stage, mut diagrams) = (None, None);
    #[allow(unused_mut)]
    let mut surfaces = SurfaceMode::Disabled;
    while let Some(flag) = args.next() {
        let destination = match flag.to_str() {
            Some("--pdf-assets") => &mut pdf_stage,
            Some("--diagram-assets") => &mut diagrams,
            #[cfg(unix)]
            Some("--surface-probe")
                if servo_host::supports_probe_transfer() && surfaces == SurfaceMode::Disabled =>
            {
                surfaces = SurfaceMode::Probe;
                continue;
            }
            #[cfg(unix)]
            Some("--page-surfaces") if surfaces == SurfaceMode::Disabled => {
                if !servo_host::supports_page_transfer() {
                    eprintln!("cate-browser-host: the workspace page connector is unavailable");
                    return ExitCode::FAILURE;
                }
                let endpoint = match page_dial::Endpoint::from_launcher() {
                    Ok(endpoint) => endpoint,
                    Err(error) => {
                        eprintln!("cate-browser-host: {error}");
                        return ExitCode::FAILURE;
                    }
                };
                if let Err(error) = cate_foundation::raise_open_files() {
                    eprintln!("cate-browser-host: the open file limit stays low: {error}");
                }
                surfaces = SurfaceMode::Pages(endpoint);
                continue;
            }
            _ => {
                eprintln!("cate-browser-host: unknown resource option");
                return ExitCode::FAILURE;
            }
        };
        let stage = args.next().filter(|stage| Path::new(stage).is_absolute());
        if destination.is_some() || stage.is_none() {
            eprintln!(
                "cate-browser-host: resource options require one explicit absolute stage each"
            );
            return ExitCode::FAILURE;
        }
        *destination = stage;
    }
    #[cfg(unix)]
    let output: Box<dyn Write> = if matches!(surfaces, SurfaceMode::Pages(_)) {
        match private_stream() {
            Ok(stream) => Box::new(io::LineWriter::new(stream)),
            Err(error) => {
                eprintln!("cate-browser-host: the private stream: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        Box::new(output.lock())
    };
    #[cfg(not(unix))]
    let output = output.lock();
    match run(
        input.lock(),
        output,
        Path::new(&profile),
        pdf_stage.as_deref().map(Path::new),
        diagrams.as_deref().map(Path::new),
        surfaces,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cate-browser-host: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::browser_host::{NONCE_BYTES, hello};

    fn bootstrap<T>(
        input: impl Read,
        output: impl Write,
        acquire: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<()> {
        control(
            input,
            output,
            RendererStatus::Unavailable,
            acquire,
            |_, _, _, _| Err(unsupported()),
        )
    }

    #[test]
    fn the_host_requires_a_complete_bootstrap_and_releases_on_eof() {
        let opening = hello([19; NONCE_BYTES]);
        let mut output = Vec::new();
        bootstrap(opening.as_slice(), &mut output, || Ok(())).unwrap();
        assert_eq!(
            output,
            bootstrap_reply(opening, BootstrapStatus::Accepted).unwrap()
        );

        output.clear();
        let error = bootstrap(
            &opening[..RECORD_BYTES - 1],
            &mut output,
            || -> io::Result<()> { unreachable!("lock after valid bootstrap") },
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(output.is_empty());
        let error = bootstrap(
            [0; RECORD_BYTES].as_slice(),
            &mut output,
            || -> io::Result<()> { unreachable!("lock after valid bootstrap") },
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(output.is_empty());
    }

    #[test]
    fn page_operations_require_a_renderer_after_profile_acceptance() {
        let opening = hello([19; NONCE_BYTES]);
        let input = [opening.as_slice(), b"page operation"].concat();
        let mut output = Vec::new();
        let error = bootstrap(input.as_slice(), &mut output, || Ok(())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            output,
            bootstrap_reply(opening, BootstrapStatus::Accepted).unwrap()
        );
    }

    #[test]
    fn repeated_queries_report_that_the_renderer_is_unavailable() {
        let opening = hello([19; NONCE_BYTES]);
        let input = [opening.as_slice(), &[QUERY_RENDERER; 2]].concat();
        let mut output = Vec::new();
        bootstrap(input.as_slice(), &mut output, || Ok(())).unwrap();
        assert_eq!(
            output[RECORD_BYTES..],
            [RendererStatus::Unavailable.encode(); 2]
        );
    }

    #[test]
    fn routed_status_advertises_page_keyboard_on_the_existing_query() {
        let opening = hello([19; NONCE_BYTES]);
        let input = [opening.as_slice(), &[QUERY_RENDERER; 2]].concat();
        let mut output = Vec::new();
        control(
            input.as_slice(),
            &mut output,
            RendererStatus::PageKeyboard,
            || Ok(()),
            |_, _, _, _| unreachable!("status query must not reach an operation"),
        )
        .unwrap();
        assert_eq!(&output[RECORD_BYTES..], [6, 6]);
    }
}
