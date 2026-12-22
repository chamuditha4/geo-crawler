//! Behaviour of `Request` against a raw TCP server that reports the exact bytes it received.

use gc_request::{BrowserKind, Os, Request};
use gc_utils::{Clearance, ClearanceCookie, Error};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Routes: `/echo` (body = raw request), `/redirect` -> `/echo`, `/slow`, `/big`, `/status/<n>`, `/links`, `/setcookie`.
async fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head_end, content_len) = loop {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_ascii_lowercase();
                        let cl = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (i + 4, cl);
                    }
                };
                while buf.len() < head_end + content_len {
                    let n = s.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let raw = String::from_utf8_lossy(&buf).to_string();
                let path = raw.split(' ').nth(1).unwrap_or("/").to_string();
                let resp = |status: &str, extra: &str, body: &[u8]| {
                    let mut r = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n", body.len()).into_bytes();
                    r.extend_from_slice(body);
                    r
                };
                let out = match path.split('?').next().unwrap() {
                    "/redirect" => resp("302 Found", "Location: /echo?landed=1\r\n", b""),
                    "/slow" => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        resp("200 OK", "", b"late")
                    }
                    "/big" => resp("200 OK", "", &vec![b'x'; 3_000_000]),
                    "/links" => resp(
                        "200 OK",
                        "Link: <https://x/2>; rel=next, <https://x/9>; rel=last\r\n",
                        b"ok",
                    ),
                    "/setcookie" => resp(
                        "200 OK",
                        "Set-Cookie: sid=abc123; Path=/; HttpOnly\r\nSet-Cookie: t=1\r\n",
                        b"ok",
                    ),
                    p if p.starts_with("/status/") => {
                        resp(&format!("{} X", &p[8..]), "", b"status")
                    }
                    _ => resp("200 OK", "Content-Type: text/plain\r\n", raw.as_bytes()),
                };
                let _ = s.write_all(&out).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// Header lines of the raw request, lower-cased names, in wire order.
fn header_lines(raw: &str) -> Vec<(String, String)> {
    raw.split("\r\n\r\n")
        .next()
        .unwrap()
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
        .collect()
}
fn get<'a>(h: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    h.iter()
        .filter(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
        .collect()
}

#[tokio::test]
async fn chrome_identity_is_coherent_on_the_wire() {
    let base = server().await;
    let r = Request::new()
        .os(Os::Linux)
        .get(&format!("{base}/echo"))
        .chrome(132)
        .send()
        .await
        .unwrap();
    let h = header_lines(&r.text());
    let ua = get(&h, "user-agent");
    assert_eq!(ua.len(), 1, "exactly one User-Agent: {ua:?}");
    assert!(
        ua[0].contains("Chrome/132") && ua[0].contains("X11; Linux"),
        "{}",
        ua[0]
    );
    let ch = get(&h, "sec-ch-ua");
    assert_eq!(ch.len(), 1, "{h:?}");
    assert!(
        ch[0].contains("\"Chromium\";v=\"132\""),
        "client hints must match the UA version: {}",
        ch[0]
    );
    assert_eq!(get(&h, "sec-ch-ua-platform"), ["\"Linux\""]);
    assert_eq!(get(&h, "accept-encoding").len(), 1);
    assert!(get(&h, "accept-language").len() == 1);
}

#[tokio::test]
async fn firefox_is_the_python_default_and_differs_from_chrome() {
    let base = server().await;
    let f = Request::new()
        .os(Os::Windows)
        .get(&format!("{base}/echo"))
        .send()
        .await
        .unwrap()
        .text();
    let fh = header_lines(&f);
    assert!(
        get(&fh, "user-agent")[0].contains("Firefox/"),
        "default browser is firefox like Python: {:?}",
        get(&fh, "user-agent")
    );
    assert!(get(&fh, "user-agent")[0].contains("Windows NT"));
    assert!(
        get(&fh, "sec-ch-ua").is_empty(),
        "Firefox sends no client hints"
    );
    let c = Request::new()
        .os(Os::Windows)
        .get(&format!("{base}/echo"))
        .browser(BrowserKind::Chrome)
        .send()
        .await
        .unwrap()
        .text();
    assert!(!get(&header_lines(&c), "sec-ch-ua").is_empty());
}

#[tokio::test]
async fn referer_and_fetch_site_are_set_once_and_consistently() {
    let base = server().await;
    let r = Request::new()
        .get(&format!("{base}/echo"))
        .chrome(132)
        .send()
        .await
        .unwrap();
    let h = header_lines(&r.text());
    assert_eq!(
        get(&h, "referer"),
        ["https://www.google.com/"],
        "Python's default referer for get"
    );
    assert_eq!(
        get(&h, "sec-fetch-site"),
        ["cross-site"],
        "one header, and not `none` while a foreign referer is present: {h:?}"
    );
    let same = Request::new()
        .get(&format!("{base}/echo"))
        .chrome(132)
        .referer(format!("{base}/prev"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        get(&header_lines(&same.text()), "sec-fetch-site"),
        ["same-origin"]
    );
    let none = Request::new()
        .get(&format!("{base}/echo"))
        .chrome(132)
        .no_referer()
        .send()
        .await
        .unwrap();
    assert!(get(&header_lines(&none.text()), "referer").is_empty());
    let post = Request::new()
        .post(&format!("{base}/echo"))
        .chrome(132)
        .send()
        .await
        .unwrap();
    assert!(
        get(&header_lines(&post.text()), "referer").is_empty(),
        "only GET has the Google default"
    );
}

#[tokio::test]
async fn custom_user_agent_headers_cookies_and_bodies() {
    let base = server().await;
    let r = Request::with(None, Some("MyBot/1.0".into()))
        .get(&format!("{base}/echo?x=1"))
        .param("a b", "c&d")
        .header("X-Custom", "yes")
        .cookie("k", "v")
        .cookie("k2", "v2")
        .send()
        .await
        .unwrap();
    let raw = r.text();
    assert!(raw.starts_with("GET /echo?x=1&a+b=c%26d HTTP/1.1"), "{raw}");
    let h = header_lines(&raw);
    assert_eq!(get(&h, "user-agent"), ["MyBot/1.0"]);
    assert_eq!(get(&h, "x-custom"), ["yes"]);
    assert_eq!(get(&h, "cookie"), ["k=v; k2=v2"]);

    let j = Request::new()
        .post(&format!("{base}/echo"))
        .json(&serde_json::json!({"a": [1, "é"]}))
        .send()
        .await
        .unwrap()
        .text();
    assert!(j.starts_with("POST /echo"));
    assert!(get(&header_lines(&j), "content-type")[0].starts_with("application/json"));
    assert!(j.ends_with("{\"a\":[1,\"é\"]}"), "{j}");
    let f = Request::new()
        .post(&format!("{base}/echo"))
        .form([("name", "x y"), ("q", "é")])
        .send()
        .await
        .unwrap()
        .text();
    assert!(
        get(&header_lines(&f), "content-type")[0].starts_with("application/x-www-form-urlencoded")
    );
    assert!(f.ends_with("name=x+y&q=%C3%A9"), "{f}");
    let b = Request::new()
        .put(&format!("{base}/echo"))
        .body("raw-bytes")
        .send()
        .await
        .unwrap()
        .text();
    assert!(b.starts_with("PUT /echo") && b.ends_with("raw-bytes"));
}

#[tokio::test]
async fn redirects_follow_by_default_and_can_be_disabled() {
    let base = server().await;
    let r = Request::new()
        .get(&format!("{base}/redirect"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status_code, 200);
    assert!(r.url.ends_with("/echo?landed=1"), "{}", r.url);
    let n = Request::new()
        .get(&format!("{base}/redirect"))
        .allow_redirects(false)
        .send()
        .await
        .unwrap();
    assert_eq!(n.status_code, 302);
    assert_eq!(n.header("location"), Some("/echo?landed=1"));
    // Python quirk kept: delete/options do not follow redirects by default
    let d = Request::new()
        .delete(&format!("{base}/redirect"))
        .send()
        .await
        .unwrap();
    assert_eq!(d.status_code, 302);
}

#[tokio::test]
async fn response_helpers_status_links_cookies_timeout_and_size_cap() {
    let base = server().await;
    let r = Request::new()
        .get(&format!("{base}/status/404"))
        .send()
        .await
        .unwrap();
    assert!(!r.ok());
    assert!(matches!(
        r.raise_for_status(),
        Err(Error::HttpStatus { status: 404, .. })
    ));
    let l = Request::new()
        .get(&format!("{base}/links"))
        .send()
        .await
        .unwrap();
    assert_eq!(l.links()["next"]["url"], "https://x/2");
    assert_eq!(l.links()["last"]["url"], "https://x/9");
    let c = Request::new()
        .get(&format!("{base}/setcookie"))
        .send()
        .await
        .unwrap();
    assert_eq!(c.cookies()["sid"], "abc123");
    assert_eq!(c.cookies()["t"], "1");

    let t = Request::new()
        .get(&format!("{base}/slow"))
        .timeout(0.4)
        .send()
        .await
        .unwrap_err();
    assert!(matches!(t, Error::Timeout(_)), "{t:?}");
    let refused = Request::new()
        .get("http://127.0.0.1:1/")
        .timeout(3.0)
        .send()
        .await
        .unwrap_err();
    assert!(
        matches!(refused, Error::Request(_) | Error::Timeout(_)),
        "{refused:?}"
    );

    let big = Request::new()
        .max_body_bytes(1_000_000)
        .get(&format!("{base}/big"))
        .send()
        .await
        .unwrap_err();
    assert!(big.to_string().contains("exceeds"), "{big}");
    assert_eq!(
        Request::new()
            .get(&format!("{base}/big"))
            .send()
            .await
            .unwrap()
            .content()
            .len(),
        3_000_000
    );
    assert!(Request::new().get("not a url").send().await.is_err());
}

#[tokio::test]
async fn clearance_replays_cookies_ua_and_matching_tls_identity() {
    let base = server().await;
    let ua = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36";
    let cl = Clearance {
        cookies: vec![
            ClearanceCookie {
                name: "cf_clearance".into(),
                value: "tok123".into(),
                domain: "127.0.0.1".into(),
                path: "/".into(),
                secure: false,
            },
            ClearanceCookie {
                name: "other_site".into(),
                value: "no".into(),
                domain: ".elsewhere.com".into(),
                path: "/".into(),
                secure: false,
            },
        ],
        user_agent: ua.into(),
        proxy: None,
        origin: base.clone(),
    };
    let r = Request::new()
        .with_clearance(cl.clone())
        .get(&format!("{base}/echo"))
        .send()
        .await
        .unwrap();
    let h = header_lines(&r.text());
    assert_eq!(get(&h, "user-agent"), [ua]);
    assert_eq!(
        get(&h, "cookie"),
        ["cf_clearance=tok123"],
        "only cookies for this host"
    );
    assert!(
        get(&h, "sec-ch-ua")[0].contains("\"Chromium\";v=\"132\""),
        "TLS/HTTP identity follows the browser version"
    );
    assert_eq!(get(&h, "sec-ch-ua-platform"), ["\"Linux\""]);
    // explicit cookie wins over the clearance one
    let o = Request::new()
        .with_clearance(cl)
        .get(&format!("{base}/echo"))
        .cookie("cf_clearance", "mine")
        .send()
        .await
        .unwrap();
    assert_eq!(
        get(&header_lines(&o.text()), "cookie"),
        ["cf_clearance=mine"]
    );
}
