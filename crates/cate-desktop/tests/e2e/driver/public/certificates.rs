//! Certificates of an authority that exists only for one test.

use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

const SETTINGS: &str = "
[req]
distinguished_name = name
prompt = no
[name]
CN = Cate test
[authority]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign, cRLSign
subjectKeyIdentifier = hash
[ca]
default_ca = issue
[issue]
database = index.txt
new_certs_dir = .
serial = serial
default_md = sha256
policy = any
unique_subject = no
[any]
commonName = supplied
";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Good,
    Expired,
    /// Issued for another name.
    Other,
    SelfSigned,
}

/// Which certificate each name shows.
#[derive(Debug)]
pub(super) struct Certificates {
    authority: PathBuf,
    shown: Arc<Shown>,
}

#[derive(Debug, Default)]
struct Shown(HashMap<String, Arc<CertifiedKey>>);

impl ResolvesServerCert for Shown {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.get(hello.server_name()?).cloned()
    }
}

impl Certificates {
    /// Makes them in this new folder.
    pub(super) fn make(folder: &Path, names: &[(&str, Kind)]) -> Self {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("index.txt"), "").unwrap();
        fs::write(folder.join("serial"), "1000\n").unwrap();
        let mut settings = SETTINGS.to_owned();
        for (at, (name, kind)) in names.iter().enumerate() {
            let name = if *kind == Kind::Other {
                "other.example"
            } else {
                name
            };
            settings += &format!(
                "[site{at}]\nbasicConstraints = CA:FALSE\nextendedKeyUsage = serverAuth\n\
                 subjectAltName = DNS:{name}\n"
            );
        }
        fs::write(folder.join("settings"), settings).unwrap();
        openssl(
            folder,
            "req -x509 -newkey rsa:2048 -nodes -config settings -extensions authority \
             -subj /CN=Cate-test-authority -days 30 -keyout authority.key -out authority.pem",
        );
        let mut shown = Shown::default();
        for (at, (name, kind)) in names.iter().enumerate() {
            if *kind == Kind::SelfSigned {
                openssl(
                    folder,
                    &format!(
                        "req -x509 -newkey rsa:2048 -nodes -config settings -extensions site{at} \
                         -subj /CN={name} -days 30 -keyout {at}.key -out {at}.pem"
                    ),
                );
            } else {
                openssl(
                    folder,
                    &format!(
                        "req -new -newkey rsa:2048 -nodes -config settings -subj /CN={name} \
                         -keyout {at}.key -out {at}.csr"
                    ),
                );
                let dates = if *kind == Kind::Expired {
                    "-startdate 20250101000000Z -enddate 20250301000000Z"
                } else {
                    "-days 30"
                };
                openssl(
                    folder,
                    &format!(
                        "ca -batch -notext -config settings -extensions site{at} {dates} \
                         -cert authority.pem -keyfile authority.key -in {at}.csr -out {at}.pem"
                    ),
                );
            }
            let chain = CertificateDer::pem_file_iter(folder.join(format!("{at}.pem")))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let key = PrivateKeyDer::from_pem_file(folder.join(format!("{at}.key"))).unwrap();
            let key = CertifiedKey::from_der(chain, key, &aws_lc_rs::default_provider()).unwrap();
            shown.0.insert((*name).to_owned(), Arc::new(key));
        }
        Self {
            authority: folder.join("authority.pem"),
            shown: Arc::new(shown),
        }
    }

    pub(super) fn authority(&self) -> &Path {
        &self.authority
    }

    pub(super) fn server(&self) -> Arc<ServerConfig> {
        let mut server = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(self.shown.clone());
        server.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(server)
    }
}

fn openssl(folder: &Path, arguments: &str) {
    let done = Command::new("/usr/bin/openssl")
        .args(arguments.split_whitespace())
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "openssl {arguments}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
}
