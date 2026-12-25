use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
    SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys, Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, aws_lc_rs, verify_tls13_signature_with_raw_key},
    pki_types::{
        CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
    },
    server::{
        AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::CertifiedKey,
};
use std::{io, sync::Arc};

// RFC 8410 Ed25519 SubjectPublicKeyInfo, without algorithm parameters.
const SPKI_PREFIX: &[u8] = &[
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 3, 33, 0,
];
const ED25519: &[SignatureScheme] = &[SignatureScheme::ED25519];

/// An injected Ed25519 TLS identity. Callers own its generation and storage.
#[derive(Clone)]
pub struct DirectIdentity {
    key: Arc<CertifiedKey>,
    public: [u8; 44],
    provider: Arc<CryptoProvider>,
}

impl DirectIdentity {
    pub fn from_pkcs8(secret: &[u8]) -> io::Result<Self> {
        if secret.is_empty() || secret.len() > 256 {
            return Err(invalid_key());
        }
        let provider = Arc::new(aws_lc_rs::default_provider());
        let key = aws_lc_rs::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(secret))
            .map_err(|_| invalid_key())?;
        let spki = key.public_key().ok_or_else(invalid_key)?;
        let public = public_key(spki.as_ref()).ok_or_else(invalid_key)?;
        let credentials = vec![CertificateDer::from(public.to_vec())];
        Ok(Self {
            key: Arc::new(CertifiedKey::new(credentials, key)),
            public,
            provider,
        })
    }

    pub fn public_key(&self) -> &[u8; 44] {
        &self.public
    }

    pub fn valid_public_key(key: &[u8]) -> bool {
        public_key(key).is_some()
    }

    /// The pin of a raw Ed25519 key, as rendezvous messages carry it.
    pub fn public_key_from_raw(raw: &[u8; 32]) -> [u8; 44] {
        let mut public = [0; 44];
        public[..SPKI_PREFIX.len()].copy_from_slice(SPKI_PREFIX);
        public[SPKI_PREFIX.len()..].copy_from_slice(raw);
        public
    }

    pub(crate) fn client_tls(&self, runtime: [u8; 44], alpn: &[u8]) -> io::Result<ClientConfig> {
        let verifier = self.pins(&[runtime])?;
        let mut tls = ClientConfig::builder_with_provider(Arc::clone(&self.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                Arc::clone(&self.key),
            )));
        tls.alpn_protocols.push(alpn.to_vec());
        tls.enable_sni = false;
        tls.enable_early_data = false;
        tls.resumption = Resumption::disabled();
        Ok(tls)
    }

    /// `None` accepts any valid Ed25519 client key; the handshake still
    /// verifies possession. Pairing and Cate Connect listeners use it.
    pub(crate) fn server_tls(
        &self,
        clients: Option<&[[u8; 44]]>,
        alpn: &[u8],
    ) -> io::Result<ServerConfig> {
        let verifier = match clients {
            Some(clients) => self.pins(clients)?,
            None => Arc::new(PinnedKeys {
                keys: None,
                provider: Arc::clone(&self.provider),
            }),
        };
        let mut tls = ServerConfig::builder_with_provider(Arc::clone(&self.provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                Arc::clone(&self.key),
            )));
        tls.alpn_protocols.push(alpn.to_vec());
        tls.max_early_data_size = 0;
        tls.send_tls13_tickets = 0;
        tls.session_storage = Arc::new(NoServerSessionStorage {});
        Ok(tls)
    }

    fn pins(&self, keys: &[[u8; 44]]) -> io::Result<Arc<PinnedKeys>> {
        if keys.iter().any(|key| public_key(key).is_none()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid peer pin",
            ));
        }
        let mut keys = keys.to_vec();
        keys.sort_unstable();
        keys.dedup();
        Ok(Arc::new(PinnedKeys {
            keys: Some(keys),
            provider: Arc::clone(&self.provider),
        }))
    }
}

fn invalid_key() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid Ed25519 private identity",
    )
}

pub(super) fn public_key(spki: &[u8]) -> Option<[u8; 44]> {
    spki.starts_with(SPKI_PREFIX)
        .then(|| spki.try_into().ok())
        .flatten()
}

#[derive(Debug)]
struct PinnedKeys {
    /// `None` admits any key that proves possession in the handshake.
    keys: Option<Vec<[u8; 44]>>,
    provider: Arc<CryptoProvider>,
}

impl PinnedKeys {
    fn verify_pin(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
    ) -> Result<(), Error> {
        let key = public_key(cert.as_ref())
            .ok_or(Error::InvalidCertificate(CertificateError::BadEncoding))?;
        if !chain.is_empty()
            || self
                .keys
                .as_ref()
                .is_some_and(|keys| keys.binary_search(&key).is_err())
        {
            return Err(Error::InvalidCertificate(CertificateError::UnknownIssuer));
        }
        Ok(())
    }

    fn verify_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        if signature.scheme != SignatureScheme::ED25519 {
            return Err(Error::General("expected an Ed25519 TLS signature".into()));
        }
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }
}

impl ServerCertVerifier for PinnedKeys {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.verify_pin(cert, chain)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General(
            "Cate network transport requires TLS 1.3".into(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verify_signature(message, cert, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ED25519.to_vec()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for PinnedKeys {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.verify_pin(cert, chain)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General(
            "Cate network transport requires TLS 1.3".into(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.verify_signature(message, cert, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ED25519.to_vec()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
