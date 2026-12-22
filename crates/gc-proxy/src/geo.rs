//! Exit-IP geolocation for geo-sync (CLAUDE.md §5.2): a timezone/locale mismatch with the proxy's
//! country is a top bot-detection signal.

use crate::fetch::fetch_via;
use crate::upstream::Upstream;
use gc_utils::{Error, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// Where a proxy exits to the internet.
#[derive(Debug, Clone, PartialEq)]
pub struct GeoInfo {
    pub ip: String,
    pub country_code: String,
    pub timezone: String,
    pub latitude: f64,
    pub longitude: f64,
}

static CACHE: Mutex<Option<HashMap<String, GeoInfo>>> = Mutex::new(None);

fn cache_key(up: Option<&Upstream>) -> String {
    match up {
        // credentials are part of the key: sticky-session usernames pin different exits
        Some(u) => format!(
            "{}|{}",
            u.without_auth(),
            u.auth.as_ref().map(|a| a.0.as_str()).unwrap_or("")
        ),
        None => "direct".into(),
    }
}

/// Parse `ip-api.com` (`/json`) or `ipwho.is` responses.
pub fn parse_geo(v: &Value) -> Option<GeoInfo> {
    if v["status"] == "success" {
        return Some(GeoInfo {
            ip: v["query"].as_str()?.into(),
            country_code: v["countryCode"].as_str()?.into(),
            timezone: v["timezone"].as_str()?.into(),
            latitude: v["lat"].as_f64()?,
            longitude: v["lon"].as_f64()?,
        });
    }
    if v["success"] == true {
        return Some(GeoInfo {
            ip: v["ip"].as_str()?.into(),
            country_code: v["country_code"].as_str()?.into(),
            timezone: v["timezone"]["id"].as_str()?.into(),
            latitude: v["latitude"].as_f64()?,
            longitude: v["longitude"].as_f64()?,
        });
    }
    None
}

/// Look up the exit IP's location through `up` (`None` = direct). Cached per proxy for the process.
/// Python: `IPUtils.get_ip_info(proxy)` (the full IPUtils arrives in Phase 5).
pub async fn lookup(up: Option<&Upstream>) -> Result<GeoInfo> {
    let key = cache_key(up);
    if let Some(g) = CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&key)) {
        return Ok(g.clone());
    }
    let endpoints = [
        "http://ip-api.com/json/?fields=status,message,countryCode,timezone,lat,lon,query",
        "https://ipwho.is/?fields=success,ip,country_code,timezone,latitude,longitude",
    ];
    let mut last = Error::Driver("no geolocation service answered".into());
    for url in endpoints {
        match fetch_via(up, url, Duration::from_secs(20)).await {
            Ok(r) if r.status == 200 => match serde_json::from_slice::<Value>(&r.body)
                .ok()
                .as_ref()
                .and_then(parse_geo)
            {
                Some(g) => {
                    CACHE
                        .lock()
                        .unwrap()
                        .get_or_insert_with(Default::default)
                        .insert(key, g.clone());
                    return Ok(g);
                }
                None => last = Error::Driver(format!("unexpected geolocation answer from {url}")),
            },
            Ok(r) => last = Error::Driver(format!("{url} answered HTTP {}", r.status)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Forget cached lookups (e.g. after rotating a sticky session).
pub fn clear_cache() {
    *CACHE.lock().unwrap() = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_both_services() {
        let a = json!({"status":"success","query":"1.2.3.4","countryCode":"US","timezone":"America/Chicago","lat":32.7,"lon":-96.8});
        assert_eq!(parse_geo(&a).unwrap().timezone, "America/Chicago");
        let b = json!({"success":true,"ip":"5.6.7.8","country_code":"DE","timezone":{"id":"Europe/Berlin"},"latitude":52.5,"longitude":13.4});
        let g = parse_geo(&b).unwrap();
        assert_eq!(
            (g.country_code.as_str(), g.timezone.as_str()),
            ("DE", "Europe/Berlin")
        );
        assert!(parse_geo(&json!({"status":"fail"})).is_none());
    }
}
