//! Connections of drain's own, for what the programs of a database cannot do.

use crate::ErrorKind;
use crate::error::{Error, Result, bail, err};
use crate::event::Ctx;
use crate::source::{Tls, TlsMode};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore,
    SignatureScheme, StreamOwned,
};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CONNECT: Duration = Duration::from_secs(20);

trait Duplex: Read + Write + Send {}
impl<T: Read + Write + Send> Duplex for T {}

/// A connection that ends together with the job.
pub struct Stream {
    inner: Box<dyn Duplex>,
    ctx: Ctx,
    /// How long to wait for the next byte. `None` for as long as it takes.
    pub patience: Option<Duration>,
    /// `TLS 1.3, TLS13_AES_256_GCM_SHA384`
    pub tls: Option<String>,
}

impl Stream {
    pub fn tcp(host: &str, port: u16, ctx: &Ctx) -> Result<Self> {
        Ok(Self {
            inner: Box::new(connect(host, port)?),
            ctx: ctx.clone(),
            patience: None,
            tls: None,
        })
    }

    #[cfg(unix)]
    pub fn unix(path: &str, ctx: &Ctx) -> Result<Self> {
        use crate::error::Context as _;
        let stream = std::os::unix::net::UnixStream::connect(path).context(path)?;
        stream.set_read_timeout(Some(Duration::from_millis(500)))?;
        Ok(Self {
            inner: Box::new(stream),
            ctx: ctx.clone(),
            patience: None,
            tls: None,
        })
    }

    #[cfg(not(unix))]
    pub fn unix(path: &str, _: &Ctx) -> Result<Self> {
        bail!(Usage, "{path}: there are no sockets on this system")
    }

    /// `name` is what the certificate has to be for, if that is checked.
    pub fn tls(host: &str, port: u16, name: &str, tls: &Tls, ctx: &Ctx) -> Result<Self> {
        let config = Arc::new(client_config(tls)?);
        let server = ServerName::try_from(name.to_string())
            .map_err(|_| err!(Usage, "{name} is no name of a host"))?;
        let mut connection = ClientConnection::new(config, server).map_err(tls_error)?;
        let mut tcp = connect(host, port)?;
        // Errors of the handshake are better than those of the first command.
        while connection.is_handshaking() {
            match connection.complete_io(&mut tcp) {
                Ok(_) => {}
                Err(e) if waiting(&e) => ctx.check()?,
                Err(e) => {
                    return Err(
                        match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
                            Some(e) => tls_error(e.clone()),
                            None => err!(Connection, "{host}:{port} does not answer to TLS: {e}"),
                        },
                    );
                }
            }
        }
        let version = connection.protocol_version().and_then(|v| v.as_str());
        let suite = connection.negotiated_cipher_suite();
        let suite = suite.and_then(|s| s.suite().as_str()).unwrap_or_default();
        let version = version.unwrap_or("TLS").replace("TLSv1_", "TLS 1.");
        Ok(Self {
            inner: Box::new(StreamOwned::new(connection, tcp)),
            ctx: ctx.clone(),
            patience: None,
            tls: Some(format!("{version}, {suite}")),
        })
    }
}

fn waiting(e: &io::Error) -> bool {
    use io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    matches!(e.kind(), Interrupted | TimedOut | WouldBlock)
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            match self.inner.read(buf) {
                Err(e) if waiting(&e) => {
                    self.ctx.check().map_err(Error::into_io)?;
                    if self.patience.is_some_and(|p| start.elapsed() > p) {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                }
                result => return result,
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.inner.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn connect(host: &str, port: u16) -> Result<TcpStream> {
    let at = |e: io::Error| {
        Error::from(e)
            .of(ErrorKind::Connection)
            .context(format_args!("{host}:{port}"))
    };
    let mut last = None;
    for address in (host, port).to_socket_addrs().map_err(at)? {
        match TcpStream::connect_timeout(&address, CONNECT) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                // So that a job can be stopped while it waits.
                stream.set_read_timeout(Some(Duration::from_millis(500)))?;
                stream.set_write_timeout(Some(Duration::from_secs(120)))?;
                return Ok(stream);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.map_or_else(|| err!(Connection, "{host} has no address"), at))
}

fn tls_error(e: rustls::Error) -> Error {
    err!(Connection, "TLS: {e}")
}

fn client_config(tls: &Tls) -> Result<ClientConfig> {
    // The same as in dsync. The other one is much larger, and no database needs it yet.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(tls_error)?;
    let mode = tls.mode.unwrap_or(TlsMode::VerifyFull);
    let mut roots = RootCertStore::empty();
    if mode >= TlsMode::VerifyCa {
        match &tls.ca {
            Some(path) => {
                for certificate in certificates(path)? {
                    roots.add(certificate).map_err(tls_error)?;
                }
            }
            None => {
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                if roots.is_empty() {
                    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                }
            }
        }
    }
    let verifier: Arc<dyn ServerCertVerifier> = if mode >= TlsMode::VerifyCa {
        let strict = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .map_err(|e| err!(Usage, "TLS: {e}"))?;
        match mode {
            TlsMode::VerifyFull => strict,
            _ => Arc::new(AnyName(strict)),
        }
    } else {
        Arc::new(Anybody(provider))
    };
    let builder = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    Ok(match (&tls.cert, &tls.key) {
        (Some(cert), key) => {
            let key = key.as_ref().unwrap_or(cert);
            let private = PrivateKeyDer::from_pem_file(key)
                .map_err(|e| err!(Usage, "{key} has no private key: {e}"))?;
            builder
                .with_client_auth_cert(certificates(cert)?, private)
                .map_err(tls_error)?
        }
        (None, Some(key)) => bail!(Usage, "{key} needs a certificate"),
        _ => builder.with_no_client_auth(),
    })
}

fn certificates(path: &str) -> Result<Vec<CertificateDer<'static>>> {
    let all = CertificateDer::pem_file_iter(path)
        .and_then(Iterator::collect::<std::result::Result<Vec<_>, _>>);
    match all {
        Ok(all) if !all.is_empty() => Ok(all),
        Ok(_) => bail!(Usage, "{path} has no certificates"),
        Err(e) => bail!(Usage, "{path}: {e}"),
    }
}

/// For `verify-ca`: the certificate may be for another name.
#[derive(Debug)]
struct AnyName(Arc<WebPkiServerVerifier>);

/// For `require`: only protects against those who listen.
#[derive(Debug)]
struct Anybody(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AnyName {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        between: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        use rustls::Error::InvalidCertificate;
        match self.0.verify_server_cert(end, between, name, ocsp, now) {
            // The name is checked last.
            Err(InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            result => result,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.0
            .verify_tls12_signature(message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.0
            .verify_tls13_signature(message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

impl ServerCertVerifier for Anybody {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, certificate, signature, known)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, certificate, signature, known)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
