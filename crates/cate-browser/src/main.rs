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
mod pdf;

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
    // EOF is the launcher releasing its host. Page operations require the engine.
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
        "pages are not available in this browser host",
    )
}

#[cfg(unix)]
fn run(
    input: impl Read,
    output: impl Write,
    profile: &Path,
    pdf_stage: Option<&Path>,
    diagram_stage: Option<&Path>,
) -> io::Result<()> {
    control(
        input,
        output,
        RendererStatus::Unavailable,
        || {
            let lock = lock_profile(profile)?;
            let resources = pdf_stage
                .map(|stage| pdf::PdfResources::open(profile, stage))
                .transpose()?;
            let diagrams = diagram_stage
                .map(diagram::DiagramResources::open)
                .transpose()?;
            Ok((resources, diagrams, lock))
        },
        |(resources, diagrams, _), opcode, input, output| {
            use cate_protocol::browser_host::{CLOSE_DIAGRAM, OPEN_DIAGRAM, READ_DIAGRAM_RESOURCE};
            if matches!(opcode, OPEN_DIAGRAM | READ_DIAGRAM_RESOURCE | CLOSE_DIAGRAM) {
                diagrams
                    .as_mut()
                    .ok_or_else(unsupported)?
                    .control(opcode, input, output)
            } else {
                resources
                    .as_mut()
                    .ok_or_else(unsupported)?
                    .control(opcode, input, output)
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
    let (input, output) = (io::stdin(), io::stdout());
    if input.is_terminal() || output.is_terminal() {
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
    while let Some(flag) = args.next() {
        let destination = match flag.to_str() {
            Some("--pdf-assets") => &mut pdf_stage,
            Some("--diagram-assets") => &mut diagrams,
            // Pages are asked for, and answered with a renderer that is not available.
            Some("--page-surfaces") => continue,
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
    match run(
        input.lock(),
        output.lock(),
        Path::new(&profile),
        pdf_stage.as_deref().map(Path::new),
        diagrams.as_deref().map(Path::new),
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
