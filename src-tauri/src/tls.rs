//! HTTPS for connections from other computers.
//!
//! One port speaks both: a connection that opens with a TLS handshake is decrypted here,
//! anything else is plain HTTP, which `server.rs` accepts only from this computer. The
//! certificates come from a certificate authority made on first use, so other devices have to
//! trust one file (`llmeter-ca.pem`) once, even when this computer's address changes.
use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints, SanType,
};
use std::collections::HashMap;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::rustls::{self, pki_types::PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

/// Time a client gets to send its first byte and finish the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Apple devices refuse server certificates that are valid for longer than 825 days.
const SERVER_CERT_DAYS: u64 = 397;

/// The certificate other devices need to trust.
pub fn ca_cert_path(dir: &Path) -> PathBuf {
    dir.join("llmeter-ca.pem")
}

pub fn is_loopback_host(host: &str) -> bool {
    matches!(host.trim(), "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

/// Address to show for a server bound to `host`: plain HTTP only works on this computer.
pub fn base_url(host: &str, port: u16) -> String {
    let scheme = if is_loopback_host(host) { "http" } else { "https" };
    format!("{scheme}://{host}:{port}")
}

/// Makes server certificates signed by this computer's certificate authority.
pub struct Tls {
    issuer: Issuer<'static, KeyPair>,
    /// One per local address, so the certificate always names the address the client used.
    acceptors: Mutex<HashMap<IpAddr, TlsAcceptor>>,
}

impl Tls {
    /// Load the certificate authority kept in `dir`, or create it.
    pub fn load_or_create(dir: &Path) -> Result<Self, String> {
        let key_path = dir.join("llmeter-ca-key.pem");
        let key = if key_path.exists() && ca_cert_path(dir).exists() {
            let pem = std::fs::read_to_string(&key_path).map_err(|err| format!("Unable to read {}: {err}", key_path.display()))?;
            KeyPair::from_pem(&pem).map_err(|err| format!("{} is not a valid key: {err}", key_path.display()))?
        } else {
            let key = KeyPair::generate().map_err(|err| err.to_string())?;
            let cert = ca_params().self_signed(&key).map_err(|err| err.to_string())?;
            std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
            write_private(&key_path, &key.serialize_pem()).map_err(|err| format!("Unable to write {}: {err}", key_path.display()))?;
            std::fs::write(ca_cert_path(dir), cert.pem()).map_err(|err| err.to_string())?;
            key
        };
        Ok(Self { issuer: Issuer::new(ca_params(), key), acceptors: Mutex::default() })
    }

    fn acceptor(&self, ip: IpAddr) -> Result<TlsAcceptor, String> {
        let mut acceptors = self.acceptors.lock().expect("tls mutex poisoned");
        if let Some(acceptor) = acceptors.get(&ip) {
            return Ok(acceptor.clone());
        }
        let mut names = vec!["localhost".to_string()];
        // `name.local` keeps working when the router hands out another address.
        if let Some(name) = sysinfo::System::host_name() {
            let name = name.split('.').next().unwrap_or_default();
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                names.push(format!("{name}.local"));
            }
        }
        let mut params = CertificateParams::new(names).map_err(|err| err.to_string())?;
        params.subject_alt_names.push(SanType::IpAddress(ip));
        params.distinguished_name = common_name("LLMeter");
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let today = rcgen::date_time_ymd(1970, 1, 1) + Duration::from_secs(crate::auth::now_ts() as u64);
        // A day early, for devices whose clock runs behind.
        params.not_before = today - Duration::from_secs(86_400);
        // shortcut: made once per run, restart the server at least every 397 days.
        params.not_after = today + Duration::from_secs(SERVER_CERT_DAYS * 86_400);
        let key = KeyPair::generate().map_err(|err| err.to_string())?;
        let cert = params.signed_by(&key, &self.issuer).map_err(|err| err.to_string())?;
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|err| err.to_string())?
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], PrivateKeyDer::Pkcs8(key.serialize_der().into()))
            .map_err(|err| err.to_string())?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        acceptors.insert(ip, acceptor.clone());
        Ok(acceptor)
    }
}

fn common_name(name: &str) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, name);
    dn
}

fn ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = common_name("LLMeter local CA");
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    params.not_after = rcgen::date_time_ymd(2100, 1, 1);
    // A stolen key must not be able to impersonate real websites to devices that trust it.
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![GeneralSubtree::DnsName("localhost".into()), GeneralSubtree::DnsName("local".into())],
        excluded_subtrees: Vec::new(),
    });
    params
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// How a request reached the server.
#[derive(Debug, Clone, Copy)]
pub struct ConnInfo {
    /// The client runs on this computer.
    pub local: bool,
    pub encrypted: bool,
}

impl Connected<IncomingStream<'_, SecureListener>> for ConnInfo {
    fn connect_info(stream: IncomingStream<'_, SecureListener>) -> Self {
        *stream.remote_addr()
    }
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Accepts connections and does their TLS handshakes side by side, so a slow client cannot
/// hold up the others. Dropping it closes the port.
pub struct SecureListener {
    ready: mpsc::Receiver<(Box<dyn Stream>, ConnInfo)>,
}

impl SecureListener {
    /// `tls` is `None` for a server that only this computer can reach.
    pub fn new(listener: TcpListener, tls: Option<Tls>) -> Self {
        let (tx, ready) = mpsc::channel(64);
        let tls = tls.map(Arc::new);
        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = tx.closed() => break,
                    accepted = listener.accept() => accepted,
                };
                let Ok((stream, _)) = accepted else {
                    // Usually out of file handles; wait for some to close.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                };
                let (tx, tls) = (tx.clone(), tls.clone());
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, open(stream, tls.as_deref())).await {
                        Ok(Ok(ready)) => { let _ = tx.send(ready).await; }
                        Ok(Err(err)) => tracing::debug!(error = %err, "connection dropped"),
                        Err(_) => {}
                    }
                });
            }
        });
        Self { ready }
    }
}

async fn open(stream: TcpStream, tls: Option<&Tls>) -> Result<(Box<dyn Stream>, ConnInfo), String> {
    let peer = stream.peer_addr().map_err(|err| err.to_string())?.ip().to_canonical();
    let here = stream.local_addr().map_err(|err| err.to_string())?.ip().to_canonical();
    let local = peer.is_loopback() || peer == here;
    if let Some(tls) = tls {
        let mut first = [0_u8];
        stream.peek(&mut first).await.map_err(|err| err.to_string())?;
        // 0x16 is a TLS handshake record; HTTP starts with a letter.
        if first[0] == 0x16 {
            let stream = tls.acceptor(here)?.accept(stream).await.map_err(|err| err.to_string())?;
            return Ok((Box::new(stream), ConnInfo { local, encrypted: true }));
        }
    }
    Ok((Box::new(stream), ConnInfo { local, encrypted: false }))
}

impl Listener for SecureListener {
    type Io = Box<dyn Stream>;
    type Addr = ConnInfo;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(ready) => ready,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}
