//! Private native Browser fixture with an in-memory password vault.

#[cfg(unix)]
mod fixture {
    use cate_engine::{EngineConfig, browser_passwords::MemoryVault};
    use cate_protocol::{
        ClientDeclaration, Message, Reply, RpcMethod, VersionInfo,
        browser_password_rpc::{self as rpc, LoginDraft, LoginPage, SavedLogin},
    };
    use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
    use serde_json::json;
    use std::{error::Error, path::Path};
    use tokio::{
        io::{ReadHalf, WriteHalf},
        net::UnixStream,
        signal::unix::{SignalKind, signal},
        time::{Duration, Instant, timeout},
    };

    const AUTOFILL: &str = "cate-fixture-autofill";
    const CHANGE: &str = "cate-fixture-replacement";
    const AUTOFILL_VALUE: &str = "fixture-autofill-only";
    const OLD_VALUE: &str = "fixture-old-only";
    const NEW_VALUE: &str = "fixture-new-only";

    type TestResult<T> = Result<T, Box<dyn Error>>;

    struct WorkspaceClient {
        reader: FrameReader<ReadHalf<UnixStream>>,
        writer: FrameWriter<WriteHalf<UnixStream>>,
        next: u64,
    }

    impl WorkspaceClient {
        async fn connect(config: &EngineConfig, drives_pages: bool) -> TestResult<Self> {
            let stream = connect_local(&config.runtime.socket()).await?;
            let features = if drives_pages {
                vec!["pageDriver".into()]
            } else {
                Vec::new()
            };
            let connection = NegotiatedConnection::connect_client(
                stream,
                VersionInfo::default(),
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![93, u8::from(drives_pages)],
                    name: "private Browser credential fixture".into(),
                    features,
                },
                Instant::now() + Duration::from_secs(3),
            )
            .await?;
            let (reader, writer) = connection.into_parts();
            Ok(Self {
                reader,
                writer,
                next: 0,
            })
        }

        async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> TestResult<M::Output> {
            self.next += 1;
            self.writer
                .enqueue(&Frame::Control(M::request(self.next, params)?))?;
            self.writer.flush().await?;
            let frame = self.reader.next_frame().await?;
            let Some(Frame::Control(Message::Response {
                id,
                reply: Reply::Ok(value),
            })) = frame
            else {
                return Err(format!("the private runtime did not accept {}", M::SPEC.name).into());
            };
            if id != self.next {
                return Err("the private runtime returned a mismatched request identity".into());
            }
            Ok(M::decode_output(value)?)
        }
    }

    fn fixture_config(workspace: &str, data_root: &str) -> TestResult<EngineConfig> {
        let workspace = Path::new(workspace).canonicalize()?;
        let data_root = Path::new(data_root).canonicalize()?;
        let valid = workspace.file_name().and_then(|part| part.to_str()) == Some("Canvas Fixture")
            && data_root.file_name().and_then(|part| part.to_str()) == Some("d")
            && workspace.parent() == data_root.parent()
            && std::env::var("CATE_NATIVE_BROWSER_PASSWORD_FORMS").as_deref() == Ok("1");
        if !valid {
            return Err(
                "the password fixture requires its isolated native Canvas workspace".into(),
            );
        }
        Ok(EngineConfig::new(&workspace, &data_root)?)
    }

    fn loopback_origin(value: &str) -> TestResult<u16> {
        let port = value
            .strip_prefix("http://127.0.0.1:")
            .and_then(|port| port.parse::<u16>().ok())
            .filter(|port| *port != 0 && value == format!("http://127.0.0.1:{port}"))
            .ok_or("only the exact private IPv4 loopback origin can be seeded")?;
        Ok(port)
    }

    async fn serve(config: EngineConfig) -> TestResult<()> {
        let config = config.with_browser_passwords(Box::new(MemoryVault::default()))?;
        let mut term = signal(SignalKind::terminate())?;
        let runtime = config.start_local_terminals().await?;
        println!(
            "{}",
            json!({
                "runtime_id": config.runtime.runtime_id(),
                "epoch": runtime.endpoint().epoch(),
            })
        );
        runtime
            .serve(async {
                term.recv().await;
            })
            .await?;
        Ok(())
    }

    async fn check(config: EngineConfig, origin: &str, seed: bool) -> TestResult<()> {
        let port = loopback_origin(origin)?;
        let mut client = WorkspaceClient::connect(&config, seed).await?;
        if seed {
            for (username, password) in [(AUTOFILL, AUTOFILL_VALUE), (CHANGE, OLD_VALUE)] {
                let _ = client
                    .call::<rpc::Save>(&LoginDraft {
                        origin: origin.into(),
                        username: username.into(),
                        password: password.into(),
                        username_element: "username".into(),
                        password_element: "password".into(),
                    })
                    .await?;
            }
        }
        let entries = client
            .call::<rpc::Lookup>(&LoginPage {
                url: format!("{origin}/form"),
            })
            .await?;
        let other_port = if port == 1 { 2 } else { port - 1 };
        let unrelated = client
            .call::<rpc::Lookup>(&LoginPage {
                url: format!("http://127.0.0.1:{other_port}/form"),
            })
            .await?;
        let replacement = client
            .call::<rpc::Reveal>(&SavedLogin {
                origin: origin.into(),
                username: CHANGE.into(),
            })
            .await?;
        println!(
            "{}",
            json!({
                "count": entries.len(),
                "exactOrigin": entries.iter().all(|entry| entry.origin == origin),
                "otherOriginEmpty": unrelated.is_empty(),
                "autofillSeeded": entries.iter().any(|entry| entry.username == AUTOFILL),
                "spaCaptured": entries.iter().any(|entry| entry.username == "cate-formless-fixture@example.test"),
                "stepCaptured": entries.iter().any(|entry| entry.username == "cate-step-fixture"),
                "replacementSaved": replacement.is_some_and(|entry| entry.password == NEW_VALUE),
            })
        );
        Ok(())
    }

    #[tokio::main(flavor = "current_thread")]
    pub async fn run() -> TestResult<()> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.as_slice() {
            [mode, workspace, flag, data_root] if mode == "serve" && flag == "--data-root" => {
                serve(fixture_config(workspace, data_root)?).await
            }
            [mode, workspace, data_root, origin] if mode == "seed" || mode == "inspect" => {
                timeout(
                    Duration::from_secs(4),
                    check(
                        fixture_config(workspace, data_root)?,
                        origin,
                        mode == "seed",
                    ),
                )
                .await?
            }
            _ => Err("expected the private native workspace fixture invocation".into()),
        }
    }
}

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    fixture::run()
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
