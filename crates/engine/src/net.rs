//! Every connection leaves through here: modern TLS, verified against the
//! system's trust store, with no way to switch verification off.
//! Going without encryption takes an explicit choice for that account.

use crate::model::{Security, ServerConfig};
use anyhow::{Context, Result, anyhow};
use rustls_platform_verifier::BuilderVerifierExt;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::rustls::{self, ClientConfig, pki_types::ServerName};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug> Io for T {}
pub type Stream = Box<dyn Io>;

static TLS: LazyLock<Result<Arc<ClientConfig>, String>> = LazyLock::new(|| {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .and_then(|b| b.with_platform_verifier())
        .map(|b| Arc::new(b.with_no_client_auth()))
        .map_err(|e| e.to_string())
});

pub fn tls_config() -> Result<Arc<ClientConfig>> {
    TLS.clone().map_err(|e| anyhow!("Secure connections are unavailable: {e}"))
}

pub fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub async fn tcp(server: &ServerConfig) -> Result<TcpStream> {
    dial(&server.host, server.port).await
}

/// How to secure a connection when the person left that to us. This never
/// answers "not at all" for another computer.
pub async fn detect(host: &str, port: u16) -> Result<Security> {
    Ok(match port {
        993 | 465 => Security::Tls,
        143 | 587 | 25 => Security::StartTls,
        _ if is_loopback(host) => Security::Plain,
        _ if speaks_first(&dial(host, port).await?, Duration::from_secs(4)).await => Security::StartTls,
        _ => Security::Tls,
    })
}

/// A mail server greets in the open, while one that expects TLS waits for us.
async fn speaks_first(tcp: &TcpStream, wait: Duration) -> bool {
    matches!(timeout(wait, tcp.peek(&mut [0])).await, Ok(Ok(1)))
}

async fn dial(host: &str, port: u16) -> Result<TcpStream> {
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| anyhow!("{host} didn't answer on port {port}"))?
        .with_context(|| format!("Couldn't reach {host}:{port}"))?;
    tcp.set_nodelay(true).ok();
    Ok(tcp)
}

pub async fn tls(host: &str, tcp: impl Io + 'static) -> Result<Stream> {
    let name = ServerName::try_from(host.to_string()).with_context(|| format!("{host} isn't a valid server name"))?;
    let connector = tokio_rustls::TlsConnector::from(tls_config()?);
    let stream = timeout(CONNECT_TIMEOUT, connector.connect(name, tcp))
        .await
        .map_err(|_| anyhow!("{host} didn't finish the secure handshake"))?
        .with_context(|| format!("Couldn't set up a secure connection to {host}"))?;
    Ok(Box::new(stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn automatic_security_never_means_none() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            assert_eq!(detect("mail.test", 993).await.unwrap(), Security::Tls);
            assert_eq!(detect("mail.test", 587).await.unwrap(), Security::StartTls);
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let quiet = dial("127.0.0.1", port).await.unwrap();
            let _held = listener.accept().unwrap();
            assert!(!speaks_first(&quiet, Duration::from_millis(100)).await);
            let greeted = dial("127.0.0.1", port).await.unwrap();
            listener.accept().unwrap().0.write_all(b"* OK ready").unwrap();
            assert!(speaks_first(&greeted, Duration::from_secs(2)).await);
        });
    }

    #[test]
    fn accounts_saved_under_the_old_name_still_open() {
        assert_eq!(serde_json::from_str::<Security>("\"LoopbackPlain\"").unwrap(), Security::Plain);
    }
}
