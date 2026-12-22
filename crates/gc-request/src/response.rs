//! Python: `botasaurus_requests/response.py` (`Response`).

use gc_utils::{soupify, Error, Result, Soup};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use wreq::header::HeaderMap;

/// An HTTP response with the whole body in memory (capped; see `Request::max_body_bytes`).
#[derive(Debug, Clone)]
pub struct Response {
    /// Python: `status_code`
    pub status_code: u16,
    /// Python: `headers` (case-insensitive lookups through [`Response::header`]).
    pub headers: HeaderMap,
    /// Python: `url` — the final URL after redirects.
    pub url: String,
    /// `h2`, `HTTP/1.1`, ...
    pub http_version: String,
    /// Python: `elapsed`
    pub elapsed: Duration,
    /// The proxy this request went through (credentials stripped).
    pub proxy: Option<String>,
    body: Vec<u8>,
}

impl Response {
    pub(crate) fn new(
        status_code: u16,
        headers: HeaderMap,
        url: String,
        http_version: String,
        elapsed: Duration,
        proxy: Option<String>,
        body: Vec<u8>,
    ) -> Self {
        Response {
            status_code,
            headers,
            url,
            http_version,
            elapsed,
            proxy,
            body,
        }
    }

    /// Case-insensitive header lookup (first value).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// Python: `content` — raw body bytes.
    pub fn content(&self) -> &[u8] {
        &self.body
    }

    /// Python: `encoding` — from `Content-Type: ...; charset=`, default utf-8.
    pub fn encoding(&self) -> String {
        self.header("content-type")
            .and_then(|ct| {
                ct.split(';').skip(1).find_map(|p| {
                    p.trim()
                        .strip_prefix("charset=")
                        .map(|c| c.trim_matches('"').to_string())
                })
            })
            .unwrap_or_else(|| "utf-8".to_string())
    }

    /// Python: `text` — body decoded with [`Response::encoding`] (invalid bytes become U+FFFD).
    pub fn text(&self) -> String {
        let enc = encoding_rs::Encoding::for_label(self.encoding().as_bytes())
            .unwrap_or(encoding_rs::UTF_8);
        enc.decode(&self.body).0.into_owned()
    }

    /// Python: `json()` into a typed value.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    /// Python: `json()` as a dynamic value.
    pub fn json_value(&self) -> Result<Value> {
        self.json()
    }

    /// Python: `ok` — status below 400. (`Response.__bool__` is the same.)
    pub fn ok(&self) -> bool {
        self.status_code < 400
    }

    /// Python: `reason` (`http.client.responses`).
    pub fn reason(&self) -> String {
        wreq::StatusCode::from_u16(self.status_code)
            .ok()
            .and_then(|s| s.canonical_reason())
            .unwrap_or("")
            .to_string()
    }

    /// Python: `raise_for_status()` -> `requests.HTTPError` with requests' exact message.
    pub fn raise_for_status(&self) -> Result<()> {
        let kind = match self.status_code {
            400..=499 => "Client",
            500..=599 => "Server",
            _ => return Ok(()),
        };
        Err(Error::HttpStatus {
            status: self.status_code,
            message: format!(
                "{} {kind} Error: {} for url: {}",
                self.status_code,
                self.reason(),
                self.url
            ),
        })
    }

    /// Python: `cookies` — `name -> value` from every `Set-Cookie` header (attributes ignored).
    pub fn cookies(&self) -> BTreeMap<String, String> {
        self.headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|c| {
                let (nv, _) = c.split_once(';').unwrap_or((c, ""));
                let (n, v) = nv.split_once('=')?;
                Some((n.trim().to_string(), v.trim().to_string()))
            })
            .collect()
    }

    /// Python: `links` — the parsed `Link` header, keyed by `rel` (or `url`).
    pub fn links(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if let Some(h) = self.header("link") {
            for link in parse_header_links(h) {
                let key = link
                    .get("rel")
                    .or_else(|| link.get("url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                out.insert(key, Value::Object(link));
            }
        }
        out
    }

    /// Python: `soupify(response)` — the body as an HTML document.
    pub fn soup(&self) -> Soup {
        soupify(self.text())
    }

    fn require_html(&self) -> Result<()> {
        if self
            .header("content-type")
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("text/html")
        {
            Ok(())
        } else {
            Err(Error::Value("Content Type must be HTML".into()))
        }
    }

    /// Python: `get_next_data()` — the `#__NEXT_DATA__` JSON of a Next.js page.
    pub fn get_next_data(&self) -> Result<Value> {
        self.require_html()?;
        extract_next_data(&self.text())
    }

    /// Python: `get_next_page_props()` — `props.pageProps` of the Next.js data.
    pub fn get_next_page_props(&self) -> Result<Value> {
        self.require_html()?;
        extract_next_page_props(&self.text())
    }
}

/// Python: `extract_next_data(html)`.
pub fn extract_next_data(html: &str) -> Result<Value> {
    let soup = soupify(html);
    let el = soup
        .select_one("#__NEXT_DATA__")?
        .ok_or_else(|| Error::Custom("No Next.js Data Found".into()))?;
    Ok(serde_json::from_str(&el.text())?)
}

/// Python: `extract_next_page_props(html)`.
pub fn extract_next_page_props(html: &str) -> Result<Value> {
    let mut v = extract_next_data(html)?;
    for key in ["props", "pageProps"] {
        if let Some(inner) = v.get(key) {
            v = inner.clone();
        }
    }
    Ok(v)
}

/// Python: `parse_header_links` (`requests.utils`).
pub fn parse_header_links(value: &str) -> Vec<Map<String, Value>> {
    let trim = |s: &str| {
        s.trim_matches(|c| c == ' ' || c == '\'' || c == '"')
            .to_string()
    };
    let value = trim(value);
    let mut links = Vec::new();
    if value.is_empty() {
        return links;
    }
    // Python: re.split(", *<", value)
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let b: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == ',' {
            let mut j = i + 1;
            while j < b.len() && b[j] == ' ' {
                j += 1;
            }
            if j < b.len() && b[j] == '<' {
                parts.push(std::mem::take(&mut cur));
                i = j;
                continue;
            }
        }
        cur.push(b[i]);
        i += 1;
    }
    parts.push(cur);
    for val in parts {
        let (url, params) = val.split_once(';').unwrap_or((val.as_str(), ""));
        let mut link = Map::new();
        link.insert(
            "url".into(),
            Value::String(
                url.trim_matches(|c| c == '<' || c == '>' || c == ' ' || c == '\'' || c == '"')
                    .to_string(),
            ),
        );
        for p in params.split(';') {
            let Some((k, v)) = p.split_once('=') else {
                break;
            };
            if v.contains('=') {
                break; // Python: `key, value = param.split("=")` fails with >1 '='
            }
            link.insert(trim(k), Value::String(trim(v)));
        }
        links.push(link);
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(status: u16, ct: &str, body: &str) -> Response {
        let mut h = HeaderMap::new();
        h.insert("content-type", ct.parse().unwrap());
        Response::new(
            status,
            h,
            "https://x.test/a".into(),
            "h2".into(),
            Duration::ZERO,
            None,
            body.as_bytes().to_vec(),
        )
    }

    #[test]
    fn link_header_matches_requests() {
        let l = parse_header_links(
            r#"<http://a/front.jpeg>; rel=front; type="image/jpeg",<http://b/back.jpeg>; rel=back;type="image/jpeg""#,
        );
        assert_eq!(l.len(), 2);
        assert_eq!(l[0]["url"], "http://a/front.jpeg");
        assert_eq!(l[0]["rel"], "front");
        assert_eq!(l[0]["type"], "image/jpeg");
        assert_eq!(l[1]["rel"], "back");
        assert!(parse_header_links("  ").is_empty());
    }

    #[test]
    fn status_helpers() {
        assert!(resp(200, "text/plain", "").ok());
        assert!(!resp(404, "text/plain", "").ok());
        assert_eq!(resp(404, "text/plain", "").reason(), "Not Found");
        assert_eq!(
            resp(404, "text/plain", "")
                .raise_for_status()
                .unwrap_err()
                .to_string(),
            "404 Client Error: Not Found for url: https://x.test/a"
        );
        assert_eq!(
            resp(503, "text/plain", "")
                .raise_for_status()
                .unwrap_err()
                .to_string(),
            "503 Server Error: Service Unavailable for url: https://x.test/a"
        );
        assert!(resp(301, "text/plain", "").raise_for_status().is_ok());
    }

    #[test]
    fn decoding_json_and_next_data() {
        let r = resp(200, "text/html; charset=iso-8859-1", "caf\u{e9}");
        assert_eq!(r.encoding(), "iso-8859-1");
        let mut latin = resp(200, "text/html; charset=iso-8859-1", "");
        latin.body = vec![0x63, 0x61, 0x66, 0xe9];
        assert_eq!(latin.text(), "café");
        assert_eq!(
            resp(200, "application/json", r#"{"a":[1,2]}"#)
                .json_value()
                .unwrap()["a"][1],
            2
        );
        let html = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"x":1}},"page":"/"}</script></html>"#;
        let r = resp(200, "text/html", html);
        assert_eq!(r.get_next_data().unwrap()["page"], "/");
        assert_eq!(
            r.get_next_page_props().unwrap(),
            serde_json::json!({"x": 1})
        );
        assert!(resp(200, "text/html", "<p>no</p>")
            .get_next_data()
            .unwrap_err()
            .to_string()
            .contains("No Next.js Data"));
        assert!(resp(200, "application/json", "{}")
            .get_next_data()
            .unwrap_err()
            .to_string()
            .contains("must be HTML"));
    }

    #[test]
    fn set_cookie_parsing() {
        let mut r = resp(200, "text/plain", "");
        r.headers
            .append("set-cookie", "a=1; Path=/; HttpOnly".parse().unwrap());
        r.headers
            .append("set-cookie", "b=two=2; Secure".parse().unwrap());
        let c = r.cookies();
        assert_eq!((c["a"].as_str(), c["b"].as_str()), ("1", "two=2"));
    }
}
