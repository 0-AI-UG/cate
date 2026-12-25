//! A certificate that nobody trusts, made for one test.

use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use std::{fs, path::Path, process::Command, sync::Arc};

/// Makes it in this new folder. Chromium trusts what the device trusts, also
/// in tests, so no test site has a certificate that is accepted.
pub(super) fn untrusted(folder: &Path) -> Arc<ServerConfig> {
    fs::create_dir(folder).unwrap();
    let (key, certificate) = (folder.join("key.pem"), folder.join("site.pem"));
    let done = Command::new("/usr/bin/openssl")
        .args(
            "req -x509 -newkey rsa:2048 -nodes -subj /CN=self.example -days 30 \
                 -addext subjectAltName=DNS:self.example"
                .split(' '),
        )
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&certificate)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let chain = CertificateDer::pem_file_iter(certificate)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let mut server = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, PrivateKeyDer::from_pem_file(key).unwrap())
        .unwrap();
    server.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(server)
}
