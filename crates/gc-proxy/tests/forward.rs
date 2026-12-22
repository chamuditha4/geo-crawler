//! The local forwarder against independent fake upstreams (an auth-requiring HTTP proxy and a SOCKS5
//! server written here, not reusing forwarder code) and real TCP origins.

use gc_proxy::{LocalProxy, Upstream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Origin: echoes whatever it gets after sending a banner (to prove bytes flow both ways).
async fn echo_origin() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                s.write_all(b"hello-from-origin\n").await.unwrap();
                let mut buf = [0u8; 1024];
                loop {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    s.write_all(&buf[..n]).await.unwrap();
                }
            });
        }
    });
    port
}

/// Origin speaking HTTP/1.1: reports the request line and the headers it received.
async fn http_origin() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let body = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = s
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    port
}

async fn read_until(s: &mut TcpStream, pat: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(pat) {
        if s.read(&mut b).await.unwrap_or(0) == 0 {
            break;
        }
        buf.push(b[0]);
    }
    buf
}

/// HTTP proxy that demands `Proxy-Authorization: Basic dXNlcjpwYXNz` (user:pass). Counts requests.
async fn fake_http_proxy(counter: Arc<AtomicUsize>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let counter = counter.clone();
            tokio::spawn(async move {
                let head =
                    String::from_utf8_lossy(&read_until(&mut s, b"\r\n\r\n").await).to_string();
                counter.fetch_add(1, Ordering::SeqCst);
                if !head.contains("Proxy-Authorization: Basic dXNlcjpwYXNz") {
                    let _ = s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\nContent-Length: 0\r\n\r\n").await;
                    return;
                }
                let first = head.lines().next().unwrap().to_string();
                let mut it = first.split(' ');
                let (method, target) = (it.next().unwrap(), it.next().unwrap());
                if method == "CONNECT" {
                    match TcpStream::connect(target).await {
                        Ok(mut o) => {
                            s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                                .await
                                .unwrap();
                            let _ = copy_bidirectional(&mut s, &mut o).await;
                        }
                        Err(_) => {
                            let _ = s
                                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                                .await;
                        }
                    }
                } else {
                    // absolute-form GET: forward to the origin, adding a marker header
                    let rest = target.strip_prefix("http://").unwrap();
                    let (auth, path) = rest
                        .split_once('/')
                        .map(|(a, p)| (a, format!("/{p}")))
                        .unwrap_or((rest, "/".into()));
                    let mut o = TcpStream::connect(auth).await.unwrap();
                    let fwd = format!(
                        "GET {path} HTTP/1.1\r\nX-Via-Fake-Proxy: yes\r\n{}",
                        head.split_once("\r\n").unwrap().1
                    );
                    o.write_all(fwd.as_bytes()).await.unwrap();
                    let _ = copy_bidirectional(&mut s, &mut o).await;
                }
            });
        }
    });
    port
}

/// SOCKS5 server requiring user/pass `user`/`pass`.
async fn fake_socks5() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let mut h = [0u8; 2];
                s.read_exact(&mut h).await.unwrap();
                let mut methods = vec![0u8; h[1] as usize];
                s.read_exact(&mut methods).await.unwrap();
                assert!(methods.contains(&2), "client must offer user/pass");
                s.write_all(&[5, 2]).await.unwrap();
                let mut v = [0u8; 2];
                s.read_exact(&mut v).await.unwrap();
                let mut u = vec![0u8; v[1] as usize];
                s.read_exact(&mut u).await.unwrap();
                let mut pl = [0u8; 1];
                s.read_exact(&mut pl).await.unwrap();
                let mut p = vec![0u8; pl[0] as usize];
                s.read_exact(&mut p).await.unwrap();
                if u != b"user" || p != b"pass" {
                    s.write_all(&[1, 1]).await.unwrap();
                    return;
                }
                s.write_all(&[1, 0]).await.unwrap();
                let mut r = [0u8; 5];
                s.read_exact(&mut r).await.unwrap();
                assert_eq!((r[0], r[1], r[3]), (5, 1, 3), "CONNECT by domain name");
                let mut host = vec![0u8; r[4] as usize];
                s.read_exact(&mut host).await.unwrap();
                let mut port = [0u8; 2];
                s.read_exact(&mut port).await.unwrap();
                let target = format!(
                    "{}:{}",
                    String::from_utf8_lossy(&host),
                    u16::from_be_bytes(port)
                );
                match TcpStream::connect(&target).await {
                    Ok(mut o) => {
                        s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
                        let _ = copy_bidirectional(&mut s, &mut o).await;
                    }
                    Err(_) => {
                        s.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
                    }
                }
            });
        }
    });
    port
}

async fn connect_via_local(local: &LocalProxy, target: &str) -> (TcpStream, String) {
    let mut c = TcpStream::connect(("127.0.0.1", local.port()))
        .await
        .unwrap();
    c.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let head = String::from_utf8_lossy(&read_until(&mut c, b"\r\n\r\n").await).to_string();
    (c, head)
}

async fn read_line(s: &mut TcpStream) -> String {
    String::from_utf8_lossy(&read_until(s, b"\n").await).to_string()
}

#[tokio::test]
async fn connect_through_authenticated_http_upstream() {
    let hits = Arc::new(AtomicUsize::new(0));
    let (proxy, origin) = (fake_http_proxy(hits.clone()).await, echo_origin().await);
    let local =
        LocalProxy::start(Upstream::parse(&format!("http://user:pass@127.0.0.1:{proxy}")).unwrap())
            .await
            .unwrap();
    assert!(
        local.url().starts_with("http://127.0.0.1:"),
        "Chrome sees no credentials"
    );
    assert!(!local.url().contains("pass"));

    let (mut c, head) = connect_via_local(&local, &format!("127.0.0.1:{origin}")).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(read_line(&mut c).await, "hello-from-origin\n");
    c.write_all(b"ping\n").await.unwrap();
    assert_eq!(read_line(&mut c).await, "ping\n");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wrong_credentials_surface_407_and_are_counted() {
    let hits = Arc::new(AtomicUsize::new(0));
    let proxy = fake_http_proxy(hits).await;
    let local = LocalProxy::start(
        Upstream::parse(&format!("http://user:WRONG@127.0.0.1:{proxy}")).unwrap(),
    )
    .await
    .unwrap();
    let (_c, head) = connect_via_local(&local, "127.0.0.1:9").await;
    assert!(head.starts_with("HTTP/1.1 407"), "{head}");
    assert_eq!(local.stats().auth_failures.load(Ordering::SeqCst), 1);
    assert_eq!(local.stats().upstream_errors.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unreachable_target_gives_502_not_a_hang() {
    let proxy = fake_http_proxy(Arc::default()).await;
    let local =
        LocalProxy::start(Upstream::parse(&format!("http://user:pass@127.0.0.1:{proxy}")).unwrap())
            .await
            .unwrap();
    let dead = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port(); // closed right away
    let (_c, head) = connect_via_local(&local, &format!("127.0.0.1:{dead}")).await;
    assert!(head.starts_with("HTTP/1.1 502"), "{head}");
}

#[tokio::test]
async fn plain_http_gets_credentials_and_connection_close() {
    let (proxy, origin) = (fake_http_proxy(Arc::default()).await, http_origin().await);
    let local =
        LocalProxy::start(Upstream::parse(&format!("http://user:pass@127.0.0.1:{proxy}")).unwrap())
            .await
            .unwrap();
    let mut c = TcpStream::connect(("127.0.0.1", local.port()))
        .await
        .unwrap();
    // Chrome-style request: absolute-form, with its own (bogus) proxy headers that must be dropped
    c.write_all(
        format!("GET http://127.0.0.1:{origin}/path?q=1 HTTP/1.1\r\nHost: 127.0.0.1:{origin}\r\nProxy-Connection: keep-alive\r\nProxy-Authorization: Basic Ym9ndXM6Ym9ndXM=\r\nAccept: */*\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut resp = Vec::new();
    c.read_to_end(&mut resp).await.unwrap();
    let text = String::from_utf8_lossy(&resp);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(
        text.contains("GET /path?q=1 HTTP/1.1"),
        "origin-form request reached the origin: {text}"
    );
    assert!(
        text.contains("X-Via-Fake-Proxy: yes"),
        "went through the upstream proxy"
    );
    assert!(text.to_lowercase().contains("connection: close"));
    assert!(
        !text.contains("Ym9ndXM6"),
        "client-supplied Proxy-Authorization must not leak onward"
    );
}

#[tokio::test]
async fn socks5_upstream_connect_and_plain_http() {
    let (socks, origin, web) = (
        fake_socks5().await,
        echo_origin().await,
        http_origin().await,
    );
    let local = LocalProxy::start(
        Upstream::parse(&format!("socks5://user:pass@127.0.0.1:{socks}")).unwrap(),
    )
    .await
    .unwrap();
    let (mut c, head) = connect_via_local(&local, &format!("127.0.0.1:{origin}")).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(read_line(&mut c).await, "hello-from-origin\n");

    let mut c = TcpStream::connect(("127.0.0.1", local.port()))
        .await
        .unwrap();
    c.write_all(
        format!("GET http://127.0.0.1:{web}/x HTTP/1.1\r\nHost: 127.0.0.1:{web}\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    let mut resp = Vec::new();
    c.read_to_end(&mut resp).await.unwrap();
    assert!(String::from_utf8_lossy(&resp).contains("GET /x HTTP/1.1"));

    // bad SOCKS credentials -> 502 to the client
    let bad = LocalProxy::start(
        Upstream::parse(&format!("socks5://user:nope@127.0.0.1:{socks}")).unwrap(),
    )
    .await
    .unwrap();
    let (_c, head) = connect_via_local(&bad, &format!("127.0.0.1:{origin}")).await;
    assert!(head.starts_with("HTTP/1.1 502"), "{head}");
}

#[tokio::test]
async fn upstream_can_be_swapped_for_new_connections_only() {
    let (a, b) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (pa, pb, origin) = (
        fake_http_proxy(a.clone()).await,
        fake_http_proxy(b.clone()).await,
        echo_origin().await,
    );
    let local =
        LocalProxy::start(Upstream::parse(&format!("http://user:pass@127.0.0.1:{pa}")).unwrap())
            .await
            .unwrap();
    let (mut first, _) = connect_via_local(&local, &format!("127.0.0.1:{origin}")).await;
    assert_eq!(read_line(&mut first).await, "hello-from-origin\n");
    local.set_upstream(Upstream::parse(&format!("http://user:pass@127.0.0.1:{pb}")).unwrap());
    let (mut second, _) = connect_via_local(&local, &format!("127.0.0.1:{origin}")).await;
    assert_eq!(read_line(&mut second).await, "hello-from-origin\n");
    assert_eq!((a.load(Ordering::SeqCst), b.load(Ordering::SeqCst)), (1, 1));
    // the old tunnel still works
    first.write_all(b"still\n").await.unwrap();
    assert_eq!(read_line(&mut first).await, "still\n");
}

#[tokio::test]
async fn close_stops_listener_and_tunnels() {
    let (proxy, origin) = (fake_http_proxy(Arc::default()).await, echo_origin().await);
    let local =
        LocalProxy::start(Upstream::parse(&format!("http://user:pass@127.0.0.1:{proxy}")).unwrap())
            .await
            .unwrap();
    let port = local.port();
    let (mut c, _) = connect_via_local(&local, &format!("127.0.0.1:{origin}")).await;
    assert_eq!(read_line(&mut c).await, "hello-from-origin\n");
    drop(local);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut buf = [0u8; 8];
    assert_eq!(
        c.read(&mut buf).await.unwrap_or(0),
        0,
        "open tunnel is torn down"
    );
    assert!(
        TcpStream::connect(("127.0.0.1", port)).await.is_err(),
        "listener is gone"
    );
}

#[tokio::test]
async fn many_concurrent_tunnels() {
    let (proxy, origin) = (fake_http_proxy(Arc::default()).await, echo_origin().await);
    let local = Arc::new(
        LocalProxy::start(Upstream::parse(&format!("http://user:pass@127.0.0.1:{proxy}")).unwrap())
            .await
            .unwrap(),
    );
    let mut tasks = Vec::new();
    for i in 0..200 {
        let local = local.clone();
        tasks.push(tokio::spawn(async move {
            let (mut c, head) = connect_via_local(&local, &format!("127.0.0.1:{origin}")).await;
            assert!(head.starts_with("HTTP/1.1 200"));
            assert_eq!(read_line(&mut c).await, "hello-from-origin\n");
            let msg = format!("msg-{i}\n");
            c.write_all(msg.as_bytes()).await.unwrap();
            assert_eq!(read_line(&mut c).await, msg);
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert!(local.stats().connections.load(Ordering::SeqCst) >= 200);
}
