//! Local auth-forwarding proxy (replaces Node `proxy-chain`). Chrome cannot take `user:pass@` in
//! `--proxy-server`, so Chrome talks to `127.0.0.1:<port>` and this listener adds the credentials.
//!
//! * `CONNECT` (all HTTPS): tunnel through an HTTP upstream (`Proxy-Authorization: Basic`) or SOCKS5
//!   (username/password auth), then relay bytes.
//! * Plain `http://` requests: the head is rewritten (credentials added, `Connection: close`) so every
//!   request gets its own authenticated upstream connection.
//! * The upstream can be swapped at runtime ([`LocalProxy::set_upstream`]); it applies to the next new
//!   connection — this is how the Proxy Timeline rotates a live browser without restarting Chrome.
//!
//! Raw tokio (no hyper): a few KB per connection, no per-request allocations beyond the head.

use crate::upstream::{Scheme, Upstream};
use gc_utils::{Error, Result};
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

const MAX_HEAD: usize = 64 * 1024;
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Connection counters (cheap health signal for the timeline).
#[derive(Debug, Default)]
pub struct Stats {
    pub connections: AtomicU64,
    pub upstream_errors: AtomicU64,
    /// Upstream answered 407 (bad credentials) at least this many times.
    pub auth_failures: AtomicU64,
}

/// A running local forwarder. Dropping it (or [`LocalProxy::close`]) stops the listener and every tunnel.
pub struct LocalProxy {
    addr: SocketAddr,
    upstream: Arc<RwLock<Arc<Upstream>>>,
    stats: Arc<Stats>,
    shutdown: watch::Sender<bool>,
}

impl LocalProxy {
    /// Listen on `127.0.0.1:<random port>`.
    pub async fn start(upstream: Upstream) -> Result<LocalProxy> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let upstream = Arc::new(RwLock::new(Arc::new(upstream)));
        let stats = Arc::new(Stats::default());
        let (shutdown, rx) = watch::channel(false);
        let (up, st) = (upstream.clone(), stats.clone());
        tokio::spawn(async move {
            let mut stop = rx.clone();
            loop {
                tokio::select! {
                    _ = stop.changed() => break,
                    accepted = listener.accept() => {
                        let Ok((sock, _)) = accepted else { continue };
                        let _ = sock.set_nodelay(true);
                        let current = up.read().unwrap().clone();
                        st.connections.fetch_add(1, Ordering::Relaxed);
                        let (st, mut stop) = (st.clone(), rx.clone());
                        tokio::spawn(async move {
                            tokio::select! {
                                _ = stop.changed() => {}
                                r = handle(sock, current, &st) => {
                                    if let Err(e) = r {
                                        tracing::debug!("proxy connection ended: {e}");
                                    }
                                }
                            }
                        });
                    }
                }
            }
        });
        Ok(LocalProxy {
            addr,
            upstream,
            stats,
            shutdown,
        })
    }

    /// `http://127.0.0.1:<port>` — what goes into Chrome's `--proxy-server`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }

    /// The upstream currently used for new connections.
    pub fn upstream(&self) -> Arc<Upstream> {
        self.upstream.read().unwrap().clone()
    }

    /// Switch the upstream for every **new** connection (existing tunnels keep their exit).
    pub fn set_upstream(&self, upstream: Upstream) {
        *self.upstream.write().unwrap() = Arc::new(upstream);
    }

    /// Stop listening and drop every open tunnel.
    pub fn close(&self) {
        let _ = self.shutdown.send(true);
    }
}

impl Drop for LocalProxy {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------- request handling ----------

async fn read_head(s: &mut TcpStream) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(i + 4);
            return Ok((buf, rest));
        }
        if buf.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request head too large",
            ));
        }
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn reply(client: &mut TcpStream, status: &str) {
    let _ = client
        .write_all(
            format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await;
}

async fn handle(mut client: TcpStream, up: Arc<Upstream>, stats: &Stats) -> io::Result<()> {
    let (head, rest) = read_head(&mut client).await?;
    let text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.splitn(3, ' ');
    let (method, target, version) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("HTTP/1.1"),
    );

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = split_host_port(target, 443) else {
            reply(&mut client, "400 Bad Request").await;
            return Ok(());
        };
        match open_tunnel(&up, &host, port).await {
            Ok((mut upstream_sock, leftover)) => {
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
                if !leftover.is_empty() {
                    client.write_all(&leftover).await?;
                }
                if !rest.is_empty() {
                    upstream_sock.write_all(&rest).await?;
                }
                let _ = copy_bidirectional(&mut client, &mut upstream_sock).await;
            }
            Err(TunnelError::Status(line)) => {
                if line.contains(" 407") {
                    stats.auth_failures.fetch_add(1, Ordering::Relaxed);
                }
                stats.upstream_errors.fetch_add(1, Ordering::Relaxed);
                reply(&mut client, &line_without_version(&line)).await;
            }
            Err(TunnelError::Io(e)) => {
                stats.upstream_errors.fetch_add(1, Ordering::Relaxed);
                tracing::debug!("upstream connect failed: {e}");
                reply(&mut client, "502 Bad Gateway").await;
            }
        }
        return Ok(());
    }

    // Plain HTTP request in absolute-form: http://host[:port]/path
    let Some(url_rest) = target.strip_prefix("http://") else {
        reply(&mut client, "400 Bad Request").await;
        return Ok(());
    };
    let (authority, path) = match url_rest.find('/') {
        Some(i) => (&url_rest[..i], &url_rest[i..]),
        None => (url_rest, "/"),
    };
    let Some((host, port)) = split_host_port(authority, 80) else {
        reply(&mut client, "400 Bad Request").await;
        return Ok(());
    };

    let mut out = Vec::with_capacity(head.len() + 128);
    let (mut upstream_sock, request_line_out) = match up.scheme {
        Scheme::Http => {
            let s = connect_timeout(&up.host, up.port).await?;
            (s, format!("{method} {target} {version}"))
        }
        Scheme::Socks5 => match socks5_connect(&up, &host, port).await {
            Ok(s) => (s, format!("{method} {path} {version}")),
            Err(e) => {
                stats.upstream_errors.fetch_add(1, Ordering::Relaxed);
                tracing::debug!("socks5 failed: {e}");
                reply(&mut client, "502 Bad Gateway").await;
                return Ok(());
            }
        },
    };
    out.extend_from_slice(request_line_out.as_bytes());
    out.extend_from_slice(b"\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let name = line
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "proxy-authorization" | "proxy-connection" | "connection" | "keep-alive"
        ) {
            continue;
        }
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if up.scheme == Scheme::Http {
        if let Some(h) = up.basic_header() {
            out.extend_from_slice(format!("Proxy-Authorization: {h}\r\n").as_bytes());
        }
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    upstream_sock.write_all(&out).await?;
    if !rest.is_empty() {
        upstream_sock.write_all(&rest).await?;
    }
    let _ = copy_bidirectional(&mut client, &mut upstream_sock).await;
    Ok(())
}

fn line_without_version(status_line: &str) -> String {
    status_line
        .split_once(' ')
        .map_or("502 Bad Gateway", |x| x.1)
        .to_string()
}

fn split_host_port(s: &str, default: u16) -> Option<(String, u16)> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        let port = tail
            .strip_prefix(':')
            .map(str::parse)
            .transpose()
            .ok()?
            .unwrap_or(default);
        return Some((h.to_string(), port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => Some((h.to_string(), p.parse().ok()?)),
        _ if !s.is_empty() => Some((s.to_string(), default)),
        _ => None,
    }
}

async fn connect_timeout(host: &str, port: u16) -> io::Result<TcpStream> {
    let s = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "upstream connect timed out"))??;
    let _ = s.set_nodelay(true);
    Ok(s)
}

#[derive(Debug)]
pub(crate) enum TunnelError {
    /// The upstream answered with a non-200 status (the full status line).
    Status(String),
    Io(io::Error),
}
impl From<io::Error> for TunnelError {
    fn from(e: io::Error) -> Self {
        TunnelError::Io(e)
    }
}

/// Open a TCP tunnel to `host:port` through `up`. Returns the stream and any bytes the upstream sent
/// right after its `200` (normally none).
pub(crate) async fn open_tunnel(
    up: &Upstream,
    host: &str,
    port: u16,
) -> std::result::Result<(TcpStream, Vec<u8>), TunnelError> {
    match up.scheme {
        Scheme::Socks5 => Ok((socks5_connect(up, host, port).await?, Vec::new())),
        Scheme::Http => {
            let mut s = connect_timeout(&up.host, up.port).await?;
            let mut req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
            if let Some(h) = up.basic_header() {
                req.push_str(&format!("Proxy-Authorization: {h}\r\n"));
            }
            req.push_str("Proxy-Connection: keep-alive\r\n\r\n");
            s.write_all(req.as_bytes()).await?;
            let (head, rest) = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, read_head(&mut s))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "upstream CONNECT timed out")
                })??;
            let status_line = String::from_utf8_lossy(&head)
                .lines()
                .next()
                .unwrap_or("")
                .to_string();
            let code = status_line.split(' ').nth(1).unwrap_or("");
            if code == "200" {
                Ok((s, rest))
            } else {
                Err(TunnelError::Status(status_line))
            }
        }
    }
}

/// Minimal SOCKS5 client (RFC 1928 + RFC 1929 username/password), domain-name addressing.
pub(crate) async fn socks5_connect(up: &Upstream, host: &str, port: u16) -> io::Result<TcpStream> {
    let bad = |m: &str| io::Error::other(m.to_string());
    let mut s = connect_timeout(&up.host, up.port).await?;
    if up.auth.is_some() {
        s.write_all(&[5, 2, 0, 2]).await?;
    } else {
        s.write_all(&[5, 1, 0]).await?;
    }
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await?;
    if r[0] != 5 {
        return Err(bad("not a SOCKS5 server"));
    }
    match r[1] {
        0 => {}
        2 => {
            let (u, p) = up
                .auth
                .as_ref()
                .ok_or_else(|| bad("proxy demands credentials"))?;
            if u.len() > 255 || p.len() > 255 {
                return Err(bad("SOCKS5 credentials too long"));
            }
            let mut m = vec![1, u.len() as u8];
            m.extend_from_slice(u.as_bytes());
            m.push(p.len() as u8);
            m.extend_from_slice(p.as_bytes());
            s.write_all(&m).await?;
            let mut a = [0u8; 2];
            s.read_exact(&mut a).await?;
            if a[1] != 0 {
                return Err(bad("SOCKS5 authentication failed"));
            }
        }
        _ => return Err(bad("SOCKS5 server accepted no offered auth method")),
    }
    if host.len() > 255 {
        return Err(bad("host name too long"));
    }
    let mut req = vec![5, 1, 0, 3, host.len() as u8];
    req.extend_from_slice(host.as_bytes());
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).await?;
    let mut h = [0u8; 4];
    s.read_exact(&mut h).await?;
    if h[1] != 0 {
        return Err(bad(&format!("SOCKS5 connect failed (code {})", h[1])));
    }
    let skip = match h[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await?;
            l[0] as usize + 2
        }
        _ => return Err(bad("bad SOCKS5 address type")),
    };
    let mut sink = vec![0u8; skip];
    s.read_exact(&mut sink).await?;
    Ok(s)
}

impl From<TunnelError> for Error {
    fn from(e: TunnelError) -> Self {
        match e {
            TunnelError::Status(l) => Error::Driver(format!("upstream proxy answered: {l}")),
            TunnelError::Io(e) => Error::Io(e),
        }
    }
}
