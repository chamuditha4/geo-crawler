//! Python: `botasaurus/ip_utils.py` (`IPUtils`).

use crate::Request;
use gc_utils::{Error, LocalStorage, Result};
use serde_json::{Map, Value};

const PRIORITY_KEYS: [&str; 10] = [
    "ip",
    "country",
    "region",
    "city",
    "postal",
    "coordinates",
    "latitude",
    "longitude",
    "timezone",
    "org",
];

/// Python: `reorganize_dict_by_importance`.
pub fn reorganize_by_importance(input: &Map<String, Value>) -> Map<String, Value> {
    PRIORITY_KEYS
        .iter()
        .map(|k| {
            (
                (*k).to_string(),
                input.get(*k).cloned().unwrap_or(Value::Null),
            )
        })
        .collect()
}

/// Python: the `loc` -> `coordinates` / `latitude` / `longitude` enrichment in `get_ip_info`.
pub fn add_coordinates(data: &mut Map<String, Value>) {
    if let Some(loc) = data.get("loc").and_then(Value::as_str).map(String::from) {
        if let Some((lat, lon)) = loc.split_once(',') {
            data.insert("coordinates".into(), Value::String(loc.clone()));
            data.insert("latitude".into(), Value::String(lat.to_string()));
            data.insert("longitude".into(), Value::String(lon.to_string()));
        }
    }
}

fn storage() -> LocalStorage {
    LocalStorage::at("botasaurus_storage.json")
}

async fn fetch_text(url: &str, proxy: Option<&str>) -> Result<String> {
    let mut req = Request::new();
    if let Some(p) = proxy {
        req = req.proxy(p);
    }
    let r = req
        .get(url)
        .fetch_style()
        .header("Accept", "application/json, text/plain, */*")
        .no_referer()
        .timeout(10.0)
        .send()
        .await?;
    Ok(r.text())
}

/// Python: `_find_ip(attempts=5, proxy)`: `checkip.amazonaws.com` first, `api.ipify.org` after a timeout.
async fn find_ip(proxy: Option<&str>) -> Option<String> {
    let mut retry = false;
    for attempt in 0..5 {
        let url = if retry {
            "https://api.ipify.org"
        } else {
            "https://checkip.amazonaws.com/"
        };
        match fetch_text(url, proxy).await {
            Ok(t) => return Some(t.trim().to_string()),
            Err(Error::Timeout(_)) if attempt < 4 => {
                println!("ReadTimeout occurred. Retrying...");
                retry = true;
            }
            Err(Error::Timeout(_)) => {
                println!("Max attempts reached. Failed to get IP address.");
                return None;
            }
            Err(e) => {
                eprintln!("{e:?}");
                return None;
            }
        }
    }
    None
}

/// Python: `IPUtils`.
pub struct IPUtils;

impl IPUtils {
    /// Python: `IPUtils.get_ip(proxy=None)` — the public IP of this connection (or of `proxy`'s exit).
    /// Python retries forever; here it gives up after 5 rounds with an error.
    pub async fn get_ip(proxy: Option<&str>) -> Result<String> {
        for _ in 0..5 {
            if let Some(ip) = find_ip(proxy).await {
                return Ok(ip);
            }
            println!("Failed to get IP. Retrying...");
        }
        Err(Error::Request(
            "could not determine the public IP address".into(),
        ))
    }

    /// Python: `IPUtils.get_ip_info(proxy=None)` — details about the IP (cached per IP in
    /// `botasaurus_storage.json`). `None` when the lookup fails, like Python.
    pub async fn get_ip_info(proxy: Option<&str>) -> Result<Option<Value>> {
        let Some(ip) = find_ip(proxy).await else {
            return Ok(None);
        };
        let store = storage();
        let mut cache = match store.get_item("ip_details_cache", Value::Object(Map::new()))? {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        if let Some(hit) = cache.get(&ip) {
            return Ok(Some(hit.clone()));
        }
        for _ in 0..=5 {
            match fetch_text("https://ipinfo.io", proxy).await {
                Ok(t) => {
                    let Ok(Value::Object(mut data)) = serde_json::from_str::<Value>(&t) else {
                        return Ok(None);
                    };
                    add_coordinates(&mut data);
                    let data = Value::Object(reorganize_by_importance(&data));
                    cache.insert(ip, data.clone());
                    store.set_item("ip_details_cache", Value::Object(cache))?;
                    return Ok(Some(data));
                }
                Err(Error::Timeout(_)) => continue,
                Err(_) => return Ok(None),
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ip_info_shape_matches_python() {
        let mut d = json!({"ip": "1.2.3.4", "city": "X", "loc": "28.6519,77.2315", "extra": 1, "org": "AS1 Foo"}).as_object().unwrap().clone();
        add_coordinates(&mut d);
        let out = reorganize_by_importance(&d);
        assert_eq!(out.keys().collect::<Vec<_>>(), PRIORITY_KEYS);
        assert_eq!(out["coordinates"], "28.6519,77.2315");
        assert_eq!(
            (out["latitude"].as_str(), out["longitude"].as_str()),
            (Some("28.6519"), Some("77.2315"))
        );
        assert_eq!(out["country"], Value::Null);
        assert!(!out.contains_key("extra"));
        let mut no_loc = json!({"ip": "1.1.1.1"}).as_object().unwrap().clone();
        add_coordinates(&mut no_loc);
        assert!(!no_loc.contains_key("latitude"));
    }
}
