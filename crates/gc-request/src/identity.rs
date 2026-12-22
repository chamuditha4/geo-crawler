//! The complete wire identity of one request: TLS ClientHello + HTTP/2 settings (from `wreq-util`, verified
//! byte-for-byte against the real Chrome — see `tests/fingerprint_e2e.rs`) and the **header set, values and
//! order** of that browser, which we build ourselves.
//!
//! Why not take `wreq-util`'s headers: they omit `upgrade-insecure-requests` / `sec-fetch-user`, put
//! `accept-encoding` last (and with a different string from the one `wreq`'s decompression layer adds), and
//! cannot place `referer` / `cookie` where the browser does. Anti-bot systems compare header *order*.

use crate::profile::{emulation, BrowserKind, Os};
use gc_utils::{Error, Result};
use wreq::header::{HeaderMap, HeaderName, HeaderValue};
use wreq::IntoEmulation;
use wreq_util::Profile;

/// How the browser would have produced this request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Top-level page load (typed URL / link click): `sec-fetch-mode: navigate`, `upgrade-insecure-requests`.
    Navigation,
    /// `fetch()` / XHR from a page: `sec-fetch-mode: cors`, `accept: */*`, `origin` on non-GET.
    Fetch,
}

#[derive(Debug, Clone, Copy)]
pub struct Identity {
    pub kind: BrowserKind,
    pub major: u32,
    pub os: Os,
    pub profile: Profile,
}

/// TLS + HTTP/2 options of the profile, with the profile's own headers removed (we supply them) and the
/// per-version quirks fixed.
pub(crate) fn wire_emulation(id: &Identity) -> wreq::Emulation {
    let mut e = emulation(id.profile, id.os).into_emulation();
    e.headers = HeaderMap::new();
    if id.kind == BrowserKind::Chrome {
        // `wreq-util` always uses the new ALPS codepoint (17613); Chrome only switched in version 133.
        // Verified against the real Chrome 132: it sends extension 17513.
        if let Some(t) = e.tls_options.as_mut() {
            t.alps_use_new_codepoint = id.major >= 133;
        }
    }
    e
}

/// The browser's own header values for this version/OS, read from the `wreq-util` profile.
struct Base {
    sec_ch_ua: Option<String>,
    sec_ch_ua_platform: Option<String>,
    sec_ch_ua_mobile: Option<String>,
    user_agent: String,
    accept_language: String,
    has_priority: bool,
}

fn base(id: &Identity) -> Base {
    let h = emulation(id.profile, id.os).into_emulation().headers;
    let get = |n: &str| h.get(n).and_then(|v| v.to_str().ok()).map(String::from);
    Base {
        sec_ch_ua: get("sec-ch-ua"),
        sec_ch_ua_platform: get("sec-ch-ua-platform"),
        sec_ch_ua_mobile: get("sec-ch-ua-mobile"),
        user_agent: get("user-agent").unwrap_or_default(),
        accept_language: get("accept-language").unwrap_or_else(|| "en-US,en;q=0.9".into()),
        has_priority: h.contains_key("priority"),
    }
}

/// The `User-Agent` this identity sends by default.
pub fn default_user_agent(id: &Identity) -> String {
    base(id).user_agent
}

pub struct HeaderInput<'a> {
    pub style: Style,
    pub method: &'a str,
    pub user_agent: Option<&'a str>,
    pub accept_language: Option<&'a str>,
    /// `Referer` value (already decided by the caller).
    pub referer: Option<&'a str>,
    /// `scheme://host` of the request URL.
    pub target_origin: &'a str,
    pub cookie: Option<String>,
    pub content_type: Option<&'a str>,
    pub content_length: Option<usize>,
    /// Extra / overriding headers from the caller (lower-cased names). Replace in place or append at the end.
    pub custom: &'a [(String, String)],
}

fn origin_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    Some(format!("{}://{}", u.scheme(), u.host_str()?)).map(|o| match u.port() {
        Some(p) => format!("{o}:{p}"),
        None => o,
    })
}

/// `sec-fetch-site` the browser would send.
fn fetch_site(target_origin: &str, referer: Option<&str>) -> &'static str {
    match referer.and_then(origin_of) {
        None => "none",
        Some(r) if r == target_origin => "same-origin",
        Some(r) => {
            // same registrable site (e.g. a.example.com -> b.example.com) is `same-site`
            let site = |o: &str| {
                o.rsplit("//")
                    .next()
                    .unwrap_or("")
                    .rsplit('.')
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(".")
            };
            if site(&r) == site(target_origin) {
                "same-site"
            } else {
                "cross-site"
            }
        }
    }
}

/// Build the headers in the browser's wire order.
pub fn build_headers(id: &Identity, i: &HeaderInput) -> Result<HeaderMap> {
    let b = base(id);
    let ua = i
        .user_agent
        .map(String::from)
        .unwrap_or_else(|| b.user_agent.clone());
    let lang = i
        .accept_language
        .map(String::from)
        .unwrap_or_else(|| b.accept_language.clone());
    let navigation = i.style == Style::Navigation;
    let post_like = !matches!(i.method, "GET" | "HEAD");
    // `none` only exists for navigations typed into the address bar; a fetch always has a page behind it.
    let mut site = fetch_site(i.target_origin, i.referer);
    if !navigation && site == "none" {
        site = "same-origin";
    }

    let mut l: Vec<(&str, String)> = Vec::with_capacity(20);
    match id.kind {
        BrowserKind::Chrome => {
            // Orders captured from the real Chrome 132 (navigation and fetch); see tests/fingerprint_e2e.rs.
            let hints = |l: &mut Vec<(&str, String)>, which: u8| {
                if let (Some(c), Some(m), Some(p)) =
                    (&b.sec_ch_ua, &b.sec_ch_ua_mobile, &b.sec_ch_ua_platform)
                {
                    match which {
                        0 => {
                            l.push(("sec-ch-ua", c.clone()));
                            l.push(("sec-ch-ua-mobile", m.clone()));
                            l.push(("sec-ch-ua-platform", p.clone()));
                        }
                        1 => l.push(("sec-ch-ua", c.clone())),
                        2 => l.push(("sec-ch-ua-mobile", m.clone())),
                        _ => l.push(("sec-ch-ua-platform", p.clone())),
                    }
                }
            };
            if navigation {
                hints(&mut l, 0);
                l.push(("upgrade-insecure-requests", "1".into()));
                l.push(("user-agent", ua));
                l.push(("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7".into()));
                if post_like {
                    if let Some(t) = i.content_type {
                        l.insert(0, ("content-type", t.into()));
                    }
                    l.push((
                        "origin",
                        i.referer
                            .and_then(origin_of)
                            .unwrap_or_else(|| i.target_origin.into()),
                    ));
                }
                l.push(("sec-fetch-site", site.into()));
                l.push(("sec-fetch-mode", "navigate".into()));
                l.push(("sec-fetch-user", "?1".into()));
                l.push(("sec-fetch-dest", "document".into()));
            } else {
                // Three orders, captured from the real Chrome 132 (stable over 4 fresh launches): the browser
                // interleaves script-set headers (`content-type`, `accept`) with its own in a fixed pattern.
                let custom_accept = i.custom.iter().any(|(k, _)| k == "accept");
                let origin = i
                    .referer
                    .and_then(origin_of)
                    .unwrap_or_else(|| i.target_origin.into());
                let with_body = post_like && i.content_type.is_some();
                if with_body {
                    // content-length, platform, UA, sec-ch-ua, content-type, mobile, accept, origin
                    if let Some(n) = i.content_length {
                        l.push(("content-length", n.to_string()));
                    }
                    hints(&mut l, 3);
                    l.push(("user-agent", ua));
                    hints(&mut l, 1);
                    if let Some(t) = i.content_type {
                        l.push(("content-type", t.into()));
                    }
                    hints(&mut l, 2);
                    l.push(("accept", "*/*".into()));
                } else if custom_accept {
                    // platform, UA, accept, sec-ch-ua, mobile
                    hints(&mut l, 3);
                    l.push(("user-agent", ua));
                    l.push(("accept", "*/*".into())); // value replaced by the caller's below
                    hints(&mut l, 1);
                    hints(&mut l, 2);
                } else {
                    // platform, UA, sec-ch-ua, mobile, accept
                    hints(&mut l, 3);
                    l.push(("user-agent", ua));
                    hints(&mut l, 1);
                    hints(&mut l, 2);
                    l.push(("accept", "*/*".into()));
                }
                if post_like || site != "same-origin" {
                    l.push(("origin", origin));
                }
                l.push(("sec-fetch-site", site.into()));
                l.push(("sec-fetch-mode", "cors".into()));
                l.push(("sec-fetch-dest", "empty".into()));
            }
            if let Some(r) = i.referer {
                l.push(("referer", r.into()));
            }
            l.push((
                "accept-encoding",
                if id.major >= 123 {
                    "gzip, deflate, br, zstd"
                } else {
                    "gzip, deflate, br"
                }
                .into(),
            ));
            l.push(("accept-language", lang));
            if let Some(c) = &i.cookie {
                l.push(("cookie", c.clone()));
            }
            if b.has_priority {
                l.push((
                    "priority",
                    if navigation { "u=0, i" } else { "u=1, i" }.into(),
                ));
            }
        }
        BrowserKind::Firefox => {
            // Firefox's order (not verifiable here: no Firefox installed — see PROGRESS.md).
            l.push(("user-agent", ua));
            l.push((
                "accept",
                if navigation {
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
                } else {
                    "*/*"
                }
                .into(),
            ));
            l.push(("accept-language", lang));
            l.push(("accept-encoding", "gzip, deflate, br, zstd".into()));
            if let Some(t) = i.content_type {
                l.push(("content-type", t.into()));
            }
            if post_like || !navigation {
                l.push((
                    "origin",
                    i.referer
                        .and_then(origin_of)
                        .unwrap_or_else(|| i.target_origin.into()),
                ));
            }
            if let Some(r) = i.referer {
                l.push(("referer", r.into()));
            }
            if let Some(c) = &i.cookie {
                l.push(("cookie", c.clone()));
            }
            if navigation {
                l.push(("upgrade-insecure-requests", "1".into()));
            }
            l.push((
                "sec-fetch-dest",
                if navigation { "document" } else { "empty" }.into(),
            ));
            l.push((
                "sec-fetch-mode",
                if navigation { "navigate" } else { "cors" }.into(),
            ));
            l.push(("sec-fetch-site", site.into()));
            if navigation {
                l.push(("sec-fetch-user", "?1".into()));
            }
            l.push(("priority", if navigation { "u=0, i" } else { "u=4" }.into()));
            l.push(("te", "trailers".into()));
        }
    }

    // Caller overrides: replace the value in its browser slot, or append unknown headers at the end.
    let mut map: Vec<(String, String)> = l.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    for (k, v) in i.custom {
        match map.iter_mut().find(|(ek, _)| ek == k) {
            Some(slot) => slot.1 = v.clone(),
            None => map.push((k.clone(), v.clone())),
        }
    }
    let mut out = HeaderMap::new();
    for (k, v) in map {
        let name = HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| Error::Value(format!("invalid header name {k:?}: {e}")))?;
        let value = HeaderValue::from_str(&v)
            .map_err(|e| Error::Value(format!("invalid header value for {k}: {e}")))?;
        out.append(name, value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::profile_for;

    fn id(kind: BrowserKind, v: u32, os: Os) -> Identity {
        let (profile, major) = profile_for(kind, Some(v));
        Identity {
            kind,
            major,
            os,
            profile,
        }
    }
    fn names(m: &HeaderMap) -> Vec<String> {
        m.keys().map(|k| k.as_str().to_string()).collect()
    }
    fn input<'a>(style: Style, method: &'a str) -> HeaderInput<'a> {
        HeaderInput {
            style,
            method,
            user_agent: None,
            accept_language: None,
            referer: None,
            target_origin: "https://x.test",
            cookie: None,
            content_type: None,
            content_length: None,
            custom: &[],
        }
    }

    #[test]
    fn chrome_navigation_order_is_the_real_one() {
        let h = build_headers(
            &id(BrowserKind::Chrome, 132, Os::Linux),
            &input(Style::Navigation, "GET"),
        )
        .unwrap();
        assert_eq!(
            names(&h),
            [
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "upgrade-insecure-requests",
                "user-agent",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-user",
                "sec-fetch-dest",
                "accept-encoding",
                "accept-language",
                "priority"
            ]
        );
        assert_eq!(h["sec-fetch-site"], "none");
        assert_eq!(h["accept-encoding"], "gzip, deflate, br, zstd");
    }

    #[test]
    fn chrome_fetch_orders_match_the_real_browser_captures() {
        let ch = id(BrowserKind::Chrome, 132, Os::Linux);
        let mut post = input(Style::Fetch, "POST");
        post.content_type = Some("application/json");
        post.content_length = Some(7);
        post.referer = Some("https://x.test/p");
        assert_eq!(
            names(&build_headers(&ch, &post).unwrap()),
            [
                "content-length",
                "sec-ch-ua-platform",
                "user-agent",
                "sec-ch-ua",
                "content-type",
                "sec-ch-ua-mobile",
                "accept",
                "origin",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "priority"
            ]
        );
        let mut get = input(Style::Fetch, "GET");
        get.referer = Some("https://x.test/p");
        assert_eq!(
            names(&build_headers(&ch, &get).unwrap()),
            [
                "sec-ch-ua-platform",
                "user-agent",
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "accept",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "priority"
            ]
        );
        let custom = [("accept".to_string(), "application/json".to_string())];
        get.custom = &custom;
        let h = build_headers(&ch, &get).unwrap();
        assert_eq!(
            names(&h),
            [
                "sec-ch-ua-platform",
                "user-agent",
                "accept",
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-fetch-site",
                "sec-fetch-mode",
                "sec-fetch-dest",
                "referer",
                "accept-encoding",
                "accept-language",
                "priority"
            ]
        );
        assert_eq!(h["accept"], "application/json");
        assert_eq!(h["priority"], "u=1, i");
    }

    #[test]
    fn referer_and_cookie_land_in_their_browser_slots() {
        let mut i = input(Style::Navigation, "GET");
        i.referer = Some("https://www.google.com/");
        i.cookie = Some("a=b".into());
        let h = build_headers(&id(BrowserKind::Chrome, 132, Os::Windows), &i).unwrap();
        let n = names(&h);
        let pos = |s: &str| n.iter().position(|x| x == s).unwrap();
        assert!(pos("sec-fetch-dest") < pos("referer") && pos("referer") < pos("accept-encoding"));
        assert!(pos("accept-language") < pos("cookie") && pos("cookie") < pos("priority"));
        assert_eq!(h["sec-fetch-site"], "cross-site");
        assert_eq!(h.get_all("user-agent").iter().count(), 1);
    }

    #[test]
    fn sec_fetch_site_logic() {
        assert_eq!(fetch_site("https://x.test", None), "none");
        assert_eq!(
            fetch_site("https://x.test", Some("https://x.test/a")),
            "same-origin"
        );
        assert_eq!(
            fetch_site("https://a.x.test", Some("https://b.x.test/")),
            "same-site"
        );
        assert_eq!(
            fetch_site("https://x.test", Some("https://www.google.com/")),
            "cross-site"
        );
        assert_eq!(
            fetch_site("http://127.0.0.1:8080", Some("http://127.0.0.1:8080/p")),
            "same-origin"
        );
    }

    #[test]
    fn old_chrome_has_no_zstd_and_custom_headers_replace_in_place() {
        let mut i = input(Style::Navigation, "GET");
        let custom = [
            ("accept-language".to_string(), "de-DE,de;q=0.9".to_string()),
            ("x-extra".to_string(), "1".to_string()),
        ];
        i.custom = &custom;
        let h = build_headers(&id(BrowserKind::Chrome, 120, Os::Mac), &i).unwrap();
        assert_eq!(h["accept-encoding"], "gzip, deflate, br");
        assert_eq!(h["accept-language"], "de-DE,de;q=0.9");
        let n = names(&h);
        assert_eq!(n.last().unwrap(), "x-extra");
        assert!(
            n.iter().position(|x| x == "accept-language").unwrap()
                < n.iter().position(|x| x == "priority").unwrap_or(usize::MAX)
        );
    }

    #[test]
    fn firefox_has_no_client_hints() {
        let h = build_headers(
            &id(BrowserKind::Firefox, 151, Os::Windows),
            &input(Style::Navigation, "GET"),
        )
        .unwrap();
        assert!(h.get("sec-ch-ua").is_none());
        assert_eq!(names(&h)[0], "user-agent");
        assert_eq!(names(&h).last().unwrap(), "te");
    }

    #[test]
    fn alps_codepoint_follows_the_chrome_version() {
        let e132 = wire_emulation(&id(BrowserKind::Chrome, 132, Os::Linux));
        let e133 = wire_emulation(&id(BrowserKind::Chrome, 133, Os::Linux));
        assert!(!e132.tls_options.unwrap().alps_use_new_codepoint);
        assert!(e133.tls_options.unwrap().alps_use_new_codepoint);
        assert!(
            wire_emulation(&id(BrowserKind::Chrome, 132, Os::Linux))
                .headers
                .is_empty(),
            "profile headers are replaced by ours"
        );
    }
}
