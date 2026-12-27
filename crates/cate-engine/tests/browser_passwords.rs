#![cfg(unix)]
//! Saved Browser passwords over the workspace connection, with the in-memory
//! vault. No test here touches a real keychain.
use cate_engine::{EngineConfig, PanelDocumentGuard, browser_passwords::MemoryVault};
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
    browser_password_rpc::{
        self as rpc, LoginDraft, LoginPage, SaveDisposition, SavedLogin, SavedLoginChange,
    },
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};

struct Peer {
    reader: FrameReader<ReadHalf<UnixStream>>,
    writer: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}
impl Peer {
    async fn connect(config: &EngineConfig, key: Option<u8>, features: &[&str]) -> Self {
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let version = VersionInfo::default();
        let deadline = Instant::now() + Duration::from_secs(3);
        let connection = match key {
            Some(key) => {
                NegotiatedConnection::connect_client(
                    stream,
                    version,
                    ClientDeclaration {
                        kind: Default::default(),
                        public_key: vec![key],
                        name: format!("password fixture {key}"),
                        features: features.iter().map(|&feature| feature.into()).collect(),
                    },
                    deadline,
                )
                .await
            }
            None => NegotiatedConnection::connect(stream, version, deadline).await,
        }
        .unwrap();
        let (reader, writer) = connection.into_parts();
        Self {
            reader,
            writer,
            next: 0,
        }
    }

    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> Reply {
        self.request(M::request(self.next + 1, params).unwrap())
            .await
    }

    async fn request(&mut self, request: Message) -> Reply {
        self.next += 1;
        self.writer.enqueue(&Frame::Control(request)).unwrap();
        self.writer.flush().await.unwrap();
        let Some(Frame::Control(Message::Response { id, reply })) =
            self.reader.next_frame().await.unwrap()
        else {
            panic!("missing password reply");
        };
        assert_eq!(id, self.next);
        reply
    }

    async fn ok<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        match self.call::<M>(params).await {
            Reply::Ok(value) => M::decode_output(value).unwrap(),
            Reply::Error(error) => panic!("{}: {error:?}", M::SPEC.name),
        }
    }
}

fn refused(reply: Reply, code: RpcErrorCode) -> bool {
    matches!(reply, Reply::Error(error) if error.code == code)
}

async fn start(config: &EngineConfig) -> (oneshot::Sender<()>, JoinHandle<()>) {
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let (stop, stopping) = oneshot::channel();
    let task = tokio::spawn(async {
        runtime
            .serve(async { stopping.await.unwrap() })
            .await
            .unwrap();
    });
    (stop, task)
}

fn draft(origin: &str, username: &str, password: &str) -> LoginDraft {
    LoginDraft {
        origin: origin.into(),
        username: username.into(),
        password: password.into(),
        username_element: "email".into(),
        password_element: "password".into(),
    }
}

#[tokio::test]
#[ignore = "gap: browser-password-import-local-vault"]
async fn local_runtime_imports_selected_login_into_its_private_vault() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d"))
            .unwrap()
            .with_browser_passwords(Box::new(MemoryVault::default()))
            .unwrap();
        let (stop, task) = start(&config).await;
        let mut settings = Peer::connect(&config, Some(1), &[]).await;
        let imported = SavedLogin {
            origin: "https://import.fixture.test".into(),
            username: "fixture-account".into(),
        };
        let password = "synthetic import value";
        assert!(settings.ok::<rpc::List>(&()).await.is_empty());

        let reply = settings
            .request(Message::Request {
                id: settings.next + 1,
                method: "browserData.importPasswords".into(),
                params: serde_json::json!({"credentials": [{
                    "origin": imported.origin,
                    "username": imported.username,
                    "password": password,
                }]}),
            })
            .await;
        let listed = settings.ok::<rpc::List>(&()).await;
        let revealed = settings.ok::<rpc::Reveal>(&imported).await;
        drop(settings);
        stop.send(()).unwrap();
        task.await.unwrap();

        match reply {
            Reply::Ok(result) => {
                assert_eq!(result["imported"], 1);
                assert_eq!(result["skipped"], 0);
            }
            Reply::Error(error) => panic!("the local password import failed: {error:?}"),
        }
        assert_eq!(listed, [imported]);
        assert_eq!(revealed.expect("missing imported login").password, password);
    })
    .await
    .expect("local password import fixture deadline");
}

#[tokio::test]
async fn saved_logins_are_admitted_listed_by_exact_origin_revealed_and_deleted() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d"))
            .unwrap()
            .with_browser_passwords(Box::new(MemoryVault::default()))
            .unwrap();
        let (stop, task) = start(&config).await;
        let mut public = Peer::connect(&config, None, &[]).await;
        let mut settings = Peer::connect(&config, Some(1), &[]).await;
        let mut page = Peer::connect(&config, Some(2), &["pageDriver"]).await;
        let login = SavedLogin {
            origin: "https://example.test".into(),
            username: "me".into(),
        };
        let first = draft("https://example.test/login", "me", "first fixture");

        // Unadmitted connections reach nothing; saving needs a page driver.
        assert!(refused(
            public.call::<rpc::List>(&()).await,
            RpcErrorCode::Unauthorized
        ));
        assert!(refused(
            public.call::<rpc::Reveal>(&login).await,
            RpcErrorCode::Unauthorized
        ));
        assert!(refused(
            public.call::<rpc::Delete>(&login).await,
            RpcErrorCode::Unauthorized
        ));
        assert!(refused(
            public.call::<rpc::Save>(&first).await,
            RpcErrorCode::Unauthorized
        ));
        assert!(refused(
            settings.call::<rpc::Save>(&first).await,
            RpcErrorCode::Unauthorized
        ));
        assert!(settings.ok::<rpc::List>(&()).await.is_empty());

        assert_eq!(
            page.ok::<rpc::Save>(&first).await,
            SavedLoginChange {
                disposition: SaveDisposition::Create,
                login: login.clone(),
            }
        );
        assert_eq!(
            page.ok::<rpc::Save>(&first).await.disposition,
            SaveDisposition::Unchanged
        );
        assert_eq!(
            page.ok::<rpc::Save>(&draft("https://EXAMPLE.test:443", "me", "second fixture"))
                .await
                .disposition,
            SaveDisposition::Update
        );
        page.ok::<rpc::Save>(&draft("https://mail.example.test", "me", "mail fixture"))
            .await;
        assert!(refused(
            page.call::<rpc::Save>(&draft("javascript:alert(1)", "me", "x"))
                .await,
            RpcErrorCode::InvalidRequest
        ));

        // Listing and lookup carry no password; lookup is exact-origin.
        let Reply::Ok(listed) = settings.call::<rpc::List>(&()).await else {
            panic!("list failed");
        };
        assert!(!listed.to_string().contains("fixture"));
        assert_eq!(rpc::List::decode_output(listed).unwrap().len(), 2);
        for (url, expected) in [
            ("https://example.test/account", vec![login.clone()]),
            ("http://example.test", vec![]),
            ("https://example.test:8443", vec![]),
            ("https://other.example.test", vec![]),
            ("https://example.test.evil.test", vec![]),
            ("not a url", vec![]),
        ] {
            assert_eq!(
                settings
                    .ok::<rpc::Lookup>(&LoginPage { url: url.into() })
                    .await,
                expected,
                "{url}"
            );
        }

        assert_eq!(
            settings
                .ok::<rpc::Reveal>(&login)
                .await
                .map(|revealed| revealed.password),
            Some("second fixture".into())
        );
        let unknown = SavedLogin {
            origin: login.origin.clone(),
            username: "nobody".into(),
        };
        assert!(settings.ok::<rpc::Reveal>(&unknown).await.is_none());
        assert!(refused(
            settings
                .call::<rpc::Reveal>(&SavedLogin {
                    origin: "https://example.test/login".into(),
                    username: "me".into(),
                })
                .await,
            RpcErrorCode::InvalidRequest
        ));

        assert!(settings.ok::<rpc::Delete>(&login).await);
        assert!(!settings.ok::<rpc::Delete>(&login).await);
        assert_eq!(
            page.ok::<rpc::List>(&()).await,
            [SavedLogin {
                origin: "https://mail.example.test".into(),
                username: "me".into(),
            }]
        );
        drop((public, settings, page));
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("saved password fixture deadline");
}

#[tokio::test]
async fn a_runtime_without_a_vault_reports_saved_passwords_unavailable() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start(&config).await;
        let mut client = Peer::connect(&config, Some(1), &["pageDriver"]).await;
        assert!(refused(
            client.call::<rpc::List>(&()).await,
            RpcErrorCode::MethodNotFound
        ));
        assert!(refused(
            client
                .call::<rpc::Save>(&draft("https://example.test", "me", "x"))
                .await,
            RpcErrorCode::MethodNotFound
        ));
        drop(client);
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("saved password fixture deadline");
}

#[tokio::test]
async fn two_matching_saved_logins_are_listed_by_name_without_private_values() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d"))
            .unwrap()
            .with_browser_passwords(Box::new(MemoryVault::default()))
            .unwrap();
        let (stop, task) = start(&config).await;
        let mut page = Peer::connect(&config, Some(11), &["pageDriver"]).await;
        let mut chooser = Peer::connect(&config, Some(12), &[]).await;
        let origin = "https://checkout.fixture.test";
        let proposed = [
            (origin, "Alice", "synthetic-alpha-value"),
            (origin, "Bob", "synthetic-beta-value"),
            (
                "https://other.fixture.test",
                "Other",
                "synthetic-other-value",
            ),
        ];
        for (origin, user, password) in proposed {
            let Reply::Ok(receipt) = page.call::<rpc::Save>(&draft(origin, user, password)).await
            else {
                panic!("the admitted fixture page could not save its synthetic login");
            };
            assert!(!receipt.to_string().contains(password));
            let added = rpc::Save::decode_output(receipt).unwrap();
            assert_eq!(added.disposition, SaveDisposition::Create);
            assert_eq!(added.login.username, user);
        }
        let Reply::Ok(result) = chooser
            .call::<rpc::Lookup>(&LoginPage {
                url: format!("{origin}/choose?session=fixture"),
            })
            .await
        else {
            panic!("the native chooser could not list saved names");
        };
        for (_, _, password) in proposed {
            assert!(!result.to_string().contains(password));
        }
        let options = rpc::Lookup::decode_output(result).unwrap();
        assert_eq!(
            options,
            [
                SavedLogin {
                    origin: origin.into(),
                    username: "Alice".into()
                },
                SavedLogin {
                    origin: origin.into(),
                    username: "Bob".into()
                },
            ]
        );
        assert_eq!(chooser.ok::<rpc::List>(&()).await.len(), 3);
        drop((page, chooser));
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("native saved login choices did not settle");
}

#[tokio::test]
async fn native_saves_keep_generated_and_supplied_login_values_out_of_metadata() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d"))
            .unwrap()
            .with_browser_passwords(Box::new(MemoryVault::default()))
            .unwrap();
        let (stop, task) = start(&config).await;
        let mut page = Peer::connect(&config, Some(11), &["pageDriver"]).await;
        let mut chooser = Peer::connect(&config, Some(12), &[]).await;

        let generated = cate_engine::browser_passwords::generate_password().unwrap();
        assert_eq!(generated.len(), 20);
        let values = [
            (
                "https://generated.example.test",
                "grace@example.test",
                generated.as_str(),
            ),
            (
                "https://supplied.example.test",
                "fixture-account",
                "existing-fixture-value",
            ),
        ];
        for (origin, username, value) in values {
            let signup_url = format!("{origin}/signup");
            let input = draft(&signup_url, username, value);
            let site = LoginPage { url: signup_url };
            assert!(chooser.ok::<rpc::Lookup>(&site).await.is_empty());

            let Reply::Ok(receipt) = page.call::<rpc::Save>(&input).await else {
                panic!("the admitted private page could not save the supplied form value");
            };
            assert!(!receipt.to_string().contains(value));
            let saved = rpc::Save::decode_output(receipt).unwrap();
            assert_eq!(saved.disposition, SaveDisposition::Create);
            let Reply::Ok(listed) = chooser.call::<rpc::Lookup>(&site).await else {
                panic!("the native chooser could not list the newly stored login");
            };
            assert!(!listed.to_string().contains(value));
            assert_eq!(
                rpc::Lookup::decode_output(listed).unwrap(),
                std::slice::from_ref(&saved.login)
            );
            let wrong_origin = LoginPage {
                url: format!("{origin}:8443/signup"),
            };
            assert!(
                page.ok::<rpc::Lookup>(&wrong_origin).await.is_empty(),
                "the admitted Browser host must not receive the offered login for another origin"
            );

            let duplicate = page.ok::<rpc::Save>(&input).await;
            assert_eq!(duplicate.disposition, SaveDisposition::Unchanged);
            assert_eq!(duplicate.login, saved.login);
            let secret = page.ok::<rpc::Reveal>(&saved.login).await.unwrap();
            assert!(
                secret.password == value,
                "the native host must recover the exact saved value"
            );
        }
        assert_eq!(chooser.ok::<rpc::List>(&()).await.len(), 2);
        drop((page, chooser));
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("the private native login storage fixture did not settle");
}
