//! Upstream proxy description. Python: `botasaurus_proxy_authentication.is_auth_proxy` / `create_proxy`.

use gc_utils::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Socks5,
}

/// A parsed upstream proxy URL (`http://user:pass@host:port`, `socks5://...`).
#[derive(Clone, PartialEq, Eq)]
pub struct Upstream {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
    pub auth: Option<(String, String)>,
}

// Credentials must never reach logs.
impl std::fmt::Debug for Upstream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Upstream({}://{}{}:{})",
            self.scheme_str(),
            if self.auth.is_some() { "***@" } else { "" },
            self.host,
            self.port
        )
    }
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Upstream {
    /// Parse a proxy URL. A bare `host:port` means plain HTTP.
    pub fn parse(url: &str) -> Result<Upstream> {
        let url = url.trim();
        let (scheme, rest) = match url.split_once("://") {
            Some(("http", r)) => (Scheme::Http, r),
            Some(("socks5" | "socks5h", r)) => (Scheme::Socks5, r),
            Some(("https", _)) => {
                return Err(Error::Unimplemented(
                    "https:// upstream proxies (TLS to the proxy itself)".into(),
                ))
            }
            Some((other, _)) => {
                return Err(Error::Value(format!("unsupported proxy scheme: {other}")))
            }
            None => (Scheme::Http, url),
        };
        let rest = rest.trim_end_matches('/');
        let (auth, hostport) = match rest.rsplit_once('@') {
            Some((a, h)) => {
                let (u, p) = a.split_once(':').unwrap_or((a, ""));
                (Some((pct_decode(u), pct_decode(p))), h)
            }
            None => (None, rest),
        };
        let (host, port) = hostport
            .rsplit_once(':')
            .ok_or_else(|| Error::Value("proxy URL needs a port".into()))?;
        let port: u16 = port
            .parse()
            .map_err(|_| Error::Value("invalid proxy port".into()))?;
        if host.is_empty() {
            return Err(Error::Value("proxy URL needs a host".into()));
        }
        Ok(Upstream {
            scheme,
            host: host.to_string(),
            port,
            auth,
        })
    }

    /// Python: `is_auth_proxy` — credentials present?
    pub fn is_auth(&self) -> bool {
        self.auth.is_some()
    }

    pub fn scheme_str(&self) -> &'static str {
        match self.scheme {
            Scheme::Http => "http",
            Scheme::Socks5 => "socks5",
        }
    }

    /// `scheme://host:port` without credentials — safe to log and to hand to Chrome when no auth is needed.
    pub fn without_auth(&self) -> String {
        format!("{}://{}:{}", self.scheme_str(), self.host, self.port)
    }

    /// `scheme://user:pass@host:port` with the credentials percent-encoded (for clients that take the
    /// credentials in the URL, like the HTTP client in `gc-request`).
    pub fn url_with_auth(&self) -> String {
        fn enc(s: &str) -> String {
            s.bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                        (b as char).to_string()
                    }
                    _ => format!("%{b:02X}"),
                })
                .collect()
        }
        match &self.auth {
            Some((u, p)) => format!(
                "{}://{}:{}@{}:{}",
                self.scheme_str(),
                enc(u),
                enc(p),
                self.host,
                self.port
            ),
            None => self.without_auth(),
        }
    }

    pub(crate) fn basic_header(&self) -> Option<String> {
        self.auth
            .as_ref()
            .map(|(u, p)| format!("Basic {}", base64(format!("{u}:{p}").as_bytes())))
    }
}

pub(crate) fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        let u = Upstream::parse("http://user:p%40ss@1.2.3.4:8000").unwrap();
        assert_eq!(u.auth, Some(("user".into(), "p@ss".into())));
        assert_eq!(
            (u.host.as_str(), u.port, u.scheme),
            ("1.2.3.4", 8000, Scheme::Http)
        );
        assert!(u.is_auth());
        let s = Upstream::parse("socks5://5.6.7.8:1080").unwrap();
        assert_eq!(s.scheme, Scheme::Socks5);
        assert!(!s.is_auth());
        assert_eq!(
            Upstream::parse("9.9.9.9:80").unwrap().without_auth(),
            "http://9.9.9.9:80"
        );
        assert!(matches!(
            Upstream::parse("https://h:1"),
            Err(Error::Unimplemented(_))
        ));
        assert!(Upstream::parse("http://nohost").is_err());
    }

    #[test]
    fn url_with_auth_roundtrips() {
        let u = Upstream::parse("http://us%40er:p%3Aw%2Fd@h.example:9").unwrap();
        assert_eq!(u.auth, Some(("us@er".into(), "p:w/d".into())));
        assert_eq!(Upstream::parse(&u.url_with_auth()).unwrap(), u);
        assert_eq!(
            Upstream::parse("socks5://h:1").unwrap().url_with_auth(),
            "socks5://h:1"
        );
    }

    #[test]
    fn debug_never_prints_credentials() {
        let u = Upstream::parse("http://geo:secretpw@h.example:1").unwrap();
        let d = format!("{u:?}");
        assert!(!d.contains("secretpw") && !d.contains("geo:"), "{d}");
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
    }
}
