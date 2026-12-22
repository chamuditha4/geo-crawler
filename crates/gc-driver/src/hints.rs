//! User-agent client hints (CLAUDE.md §5.3: the UA string, `navigator.userAgentData` and the TLS
//! fingerprint must describe the **same** browser).
//!
//! `Network.setUserAgentOverride` without `userAgentMetadata` wipes `navigator.userAgentData`
//! (empty brands, empty platform): a page that sees "Chrome 132" in the UA and no client hints knows
//! something patched the browser. So every override we send carries matching metadata.

use serde_json::{json, Value};

/// Read the browser's real client hints (run in a secure-context page, before any override).
pub const READ_HINTS_JS: &str = r#"
return (async () => {
  const d = navigator.userAgentData;
  if (!d) return null;
  const h = await d.getHighEntropyValues(['architecture','bitness','fullVersionList','model','platformVersion','uaFullVersion','wow64']);
  return { brands: h.brands, fullVersionList: h.fullVersionList, platform: h.platform, platformVersion: h.platformVersion,
           architecture: h.architecture, bitness: h.bitness, model: h.model, mobile: h.mobile, wow64: h.wow64,
           uaFullVersion: h.uaFullVersion };
})()
"#;

fn brand_list(v: &Value) -> Value {
    Value::Array(
        v.as_array()
            .map(|a| {
                a.iter()
                    .map(|b| {
                        let brand = b["brand"].as_str().unwrap_or("");
                        // a headful Chrome reports "Google Chrome" where headless reports "HeadlessChrome"
                        let brand = if brand == "HeadlessChrome" {
                            "Google Chrome"
                        } else {
                            brand
                        };
                        json!({"brand": brand, "version": b["version"]})
                    })
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// Turn the values read by [`READ_HINTS_JS`] into `userAgentMetadata`.
pub fn metadata_from_real(h: &Value) -> Option<Value> {
    if h.is_null() || h["platform"].as_str().is_none_or(str::is_empty) {
        return None;
    }
    let mut m = json!({
        "brands": brand_list(&h["brands"]),
        "fullVersionList": brand_list(&h["fullVersionList"]),
        "platform": h["platform"],
        "platformVersion": h["platformVersion"],
        "architecture": h["architecture"],
        "model": h["model"],
        "mobile": h["mobile"],
        "bitness": h["bitness"],
        "wow64": h["wow64"],
    });
    if let Some(v) = h["uaFullVersion"].as_str() {
        m["fullVersion"] = json!(v);
    }
    Some(m)
}

/// `navigator.platform` that goes with a UA string (`None` if unrecognised).
pub fn nav_platform_from_ua(ua: &str) -> Option<&'static str> {
    if ua.contains("Windows NT") {
        Some("Win32")
    } else if ua.contains("Macintosh") {
        Some("MacIntel")
    } else if ua.contains("Android") {
        Some("Linux armv81")
    } else if ua.contains("Linux") {
        Some("Linux x86_64")
    } else {
        None
    }
}

/// Build metadata that agrees with an explicit UA string (`user_agent=...`). `None` for non-Chromium
/// UAs (Firefox/Safari send no client hints; we cannot remove the API, so we leave it alone).
pub fn metadata_from_ua(ua: &str) -> Option<Value> {
    let full = ua.split("Chrome/").nth(1)?.split_whitespace().next()?;
    let major = full.split('.').next()?;
    let (platform, platform_version, arch) = if ua.contains("Windows NT") {
        ("Windows", "10.0.0", "x86")
    } else if ua.contains("Macintosh") {
        ("macOS", "14.5.0", "arm")
    } else if ua.contains("Android") {
        ("Android", "14.0.0", "")
    } else if ua.contains("Linux") {
        ("Linux", "6.8.0", "x86")
    } else {
        return None;
    };
    let mobile = ua.contains("Mobile");
    let brands = json!([
        {"brand": "Not_A Brand", "version": "24"},
        {"brand": "Chromium", "version": major},
        {"brand": "Google Chrome", "version": major},
    ]);
    let full_list = json!([
        {"brand": "Not_A Brand", "version": "24.0.0.0"},
        {"brand": "Chromium", "version": full},
        {"brand": "Google Chrome", "version": full},
    ]);
    Some(json!({
        "brands": brands,
        "fullVersionList": full_list,
        "fullVersion": full,
        "platform": platform,
        "platformVersion": platform_version,
        "architecture": arch,
        "model": "",
        "mobile": mobile,
        "bitness": if arch.is_empty() { "" } else { "64" },
        "wow64": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_hints_become_headful_looking_metadata() {
        let real = json!({
            "brands": [{"brand":"HeadlessChrome","version":"132"},{"brand":"Chromium","version":"132"},{"brand":"Not_A Brand","version":"24"}],
            "fullVersionList": [{"brand":"HeadlessChrome","version":"132.0.6834.110"},{"brand":"Chromium","version":"132.0.6834.110"}],
            "platform": "Linux", "platformVersion": "6.8.0", "architecture": "x86", "bitness": "64", "model": "",
            "mobile": false, "wow64": false, "uaFullVersion": "132.0.6834.110"
        });
        let m = metadata_from_real(&real).unwrap();
        assert_eq!(m["brands"][0]["brand"], "Google Chrome");
        assert_eq!(m["fullVersionList"][0]["brand"], "Google Chrome");
        assert_eq!(m["brands"][1]["brand"], "Chromium");
        assert_eq!(m["platform"], "Linux");
        assert_eq!(m["fullVersion"], "132.0.6834.110");
        assert!(!m.to_string().contains("Headless"));
        assert!(metadata_from_real(&Value::Null).is_none());
        assert!(
            metadata_from_real(&json!({"platform": ""})).is_none(),
            "empty hints are not usable"
        );
    }

    #[test]
    fn metadata_follows_a_custom_ua() {
        let win = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.6099.109 Safari/537.36";
        let m = metadata_from_ua(win).unwrap();
        assert_eq!(m["platform"], "Windows");
        assert_eq!(
            m["brands"][1],
            json!({"brand": "Chromium", "version": "120"})
        );
        assert_eq!(m["fullVersion"], "120.0.6099.109");
        assert_eq!(m["mobile"], false);
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
        assert_eq!(metadata_from_ua(mac).unwrap()["platform"], "macOS");
        let android = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";
        let a = metadata_from_ua(android).unwrap();
        assert_eq!(
            (a["platform"].as_str(), a["mobile"].as_bool()),
            (Some("Android"), Some(true))
        );
        assert!(metadata_from_ua(
            "Mozilla/5.0 (X11; Linux x86_64; rv:121.0) Gecko/20100101 Firefox/121.0"
        )
        .is_none());
    }
}
