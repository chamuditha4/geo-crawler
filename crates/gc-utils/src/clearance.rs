//! A browser session's "clearance" for fast HTTP follow-ups (CLAUDE.md §4.3.3).
//!
//! After a real browser solved a bot challenge (Cloudflare etc.), the cookies it earned only work
//! with the **same IP, user agent and TLS/HTTP2 fingerprint**. `Clearance` carries exactly those so
//! `Request::with_clearance` can replay them from thousands of cheap HTTP requests.

use serde::{Deserialize, Serialize};

/// One cookie as reported by CDP `Storage.getCookies`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClearanceCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
}

/// Cookies + user agent + proxy + origin of a browser session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clearance {
    pub cookies: Vec<ClearanceCookie>,
    pub user_agent: String,
    /// The proxy the browser used (with credentials) — reuse it, a clearance is bound to its IP.
    pub proxy: Option<String>,
    /// `scheme://host[:port]` of the page the cookies were earned on.
    pub origin: String,
}

impl Clearance {
    /// Does a cookie scoped to `domain`/`path` apply to a request for `host` + `request_path`?
    /// (RFC 6265 domain-match and path-match, simplified.)
    pub fn cookie_applies(
        c: &ClearanceCookie,
        host: &str,
        request_path: &str,
        https: bool,
    ) -> bool {
        if c.secure && !https {
            return false;
        }
        let d = c.domain.trim_start_matches('.').to_ascii_lowercase();
        let h = host.to_ascii_lowercase();
        // CDP reports domain cookies with a leading dot; host-only cookies have none and must not match subdomains.
        let domain_ok = h == d || (c.domain.starts_with('.') && h.ends_with(&format!(".{d}")));
        let path_ok = request_path.starts_with(&c.path)
            && (c.path.ends_with('/')
                || request_path.len() == c.path.len()
                || request_path[c.path.len()..].starts_with('/'));
        domain_ok && path_ok
    }

    /// `Cookie` header value for a URL, or `None` if no cookie applies.
    pub fn cookie_header(&self, host: &str, path: &str, https: bool) -> Option<String> {
        let parts: Vec<String> = self
            .cookies
            .iter()
            .filter(|c| Self::cookie_applies(c, host, path, https))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, domain: &str, path: &str, secure: bool) -> ClearanceCookie {
        ClearanceCookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            path: path.into(),
            secure,
        }
    }

    #[test]
    fn domain_and_path_matching() {
        let cl = Clearance {
            cookies: vec![
                c("cf_clearance", ".example.com", "/", true),
                c("host_only", "www.example.com", "/", false),
                c("scoped", ".example.com", "/app", false),
            ],
            user_agent: "UA".into(),
            proxy: None,
            origin: "https://www.example.com".into(),
        };
        assert_eq!(
            cl.cookie_header("www.example.com", "/", true).unwrap(),
            "cf_clearance=v; host_only=v"
        );
        assert_eq!(
            cl.cookie_header("sub.example.com", "/app/x", true).unwrap(),
            "cf_clearance=v; scoped=v"
        );
        assert_eq!(
            cl.cookie_header("www.example.com", "/application", true)
                .unwrap(),
            "cf_clearance=v; host_only=v",
            "/app must not match /application"
        );
        assert_eq!(
            cl.cookie_header("www.example.com", "/", false).unwrap(),
            "host_only=v",
            "secure cookies never go over http"
        );
        assert!(
            cl.cookie_header("evil-example.com", "/", true).is_none(),
            "suffix without a dot boundary must not match"
        );
        assert!(cl.cookie_header("other.org", "/", true).is_none());
        // host-only cookie (no leading dot) must not match a subdomain; the domain cookie still does
        assert_eq!(
            cl.cookie_header("a.www.example.com", "/", true).unwrap(),
            "cf_clearance=v"
        );
        assert!(
            cl.cookie_header("a.www.example.com", "/", false).is_none(),
            "http: secure cookie excluded, host-only not matching"
        );
    }
}
