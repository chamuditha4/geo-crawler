//! Tiny HTTP(S) GET through an upstream proxy. Used for health checks and exit-IP / geo lookups.
//! (The general-purpose, TLS-impersonating client is `gc-request`, Phase 5.)

use crate::forward::{open_tunnel, TunnelError};
use crate::upstream::{Scheme, Upstream};
use gc_utils::{Error, Result};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub struct FetchResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl FetchResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    use std::sync::OnceLock;
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .expect("ring supports default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

fn dechunk(mut s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = s.windows(2).position(|w| w == b"\r\n") {
        let n = usize::from_str_radix(
            String::from_utf8_lossy(&s[..i])
                .split(';')
                .next()
                .unwrap_or("")
                .trim(),
            16,
        )
        .unwrap_or(0);
        let rest = &s[i + 2..];
        if n == 0 || rest.len() < n {
            break;
        }
        out.extend_from_slice(&rest[..n]);
        s = rest[n..].strip_prefix(b"\r\n").unwrap_or(&rest[n..]);
    }
    out
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    host: &str,
    path: &str,
) -> Result<FetchResponse> {
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: geocrawler\r\nAccept: */*\r\nConnection: close\r\n\r\n").as_bytes())
        .await?;
    let mut buf = Vec::new();
    // Servers may reset after sending everything (esp. TLS without close_notify): keep what we got.
    let _ = s.read_to_end(&mut buf).await;
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| Error::Driver("malformed HTTP response".into()))?;
    let head = String::from_utf8_lossy(&buf[..split]).to_ascii_lowercase();
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body = &buf[split + 4..];
    let body = if head.contains("transfer-encoding: chunked") {
        dechunk(body)
    } else {
        body.to_vec()
    };
    Ok(FetchResponse { status, body })
}

/// `GET url` through `up` (or directly when `up` is `None`). Supports `http://` and `https://`.
pub async fn fetch_via(
    up: Option<&Upstream>,
    url: &str,
    timeout: Duration,
) -> Result<FetchResponse> {
    tokio::time::timeout(timeout, fetch_inner(up, url))
        .await
        .map_err(|_| Error::Timeout(format!("fetching {url} timed out")))?
}

async fn fetch_inner(up: Option<&Upstream>, url: &str) -> Result<FetchResponse> {
    let (tls, rest) = match url.split_once("://") {
        Some(("https", r)) => (true, r),
        Some(("http", r)) => (false, r),
        _ => return Err(Error::Value(format!("unsupported URL: {url}"))),
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h, p.parse().unwrap()),
        _ => (authority, if tls { 443 } else { 80 }),
    };

    // Plain HTTP through an HTTP proxy: absolute-form request, no tunnel.
    if let (false, Some(u)) = (tls, up.filter(|u| u.scheme == Scheme::Http)) {
        let mut s = TcpStream::connect((u.host.as_str(), u.port)).await?;
        let mut req = format!(
            "GET {url} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: geocrawler\r\nAccept: */*\r\n"
        );
        if let Some(h) = u.basic_header() {
            req.push_str(&format!("Proxy-Authorization: {h}\r\n"));
        }
        req.push_str("Connection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await?;
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf).await;
        let split = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| Error::Driver("malformed HTTP response".into()))?;
        let head = String::from_utf8_lossy(&buf[..split]).to_ascii_lowercase();
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        let body = &buf[split + 4..];
        let body = if head.contains("transfer-encoding: chunked") {
            dechunk(body)
        } else {
            body.to_vec()
        };
        return Ok(FetchResponse { status, body });
    }

    let stream = match up {
        Some(u) => match open_tunnel(u, host, port).await {
            Ok((s, _)) => s,
            Err(TunnelError::Status(l)) => {
                return Err(Error::Driver(format!("upstream proxy answered: {l}")))
            }
            Err(TunnelError::Io(e)) => return Err(e.into()),
        },
        None => TcpStream::connect((host, port)).await?,
    };
    if tls {
        let name = rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|e| Error::Value(e.to_string()))?;
        let tls = tokio_rustls::TlsConnector::from(tls_config())
            .connect(name, stream)
            .await
            .map_err(|e| Error::Driver(format!("TLS to {host} failed: {e}")))?;
        exchange(tls, authority, path).await
    } else {
        exchange(stream, authority, path).await
    }
}
