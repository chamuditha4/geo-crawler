//! Python: `local_storage_driver.py` — `driver.local_storage`. Keys and values are passed to the page as JSON
//! arguments (Python splices them into the script, which breaks on quotes).

use crate::driver::Driver;
use gc_utils::Result;
use serde_json::{json, Map, Value};

/// The page's `window.localStorage`.
#[derive(Clone)]
pub struct PageLocalStorage {
    pub(crate) driver: Driver,
}

impl PageLocalStorage {
    /// Python: `len(driver.local_storage)`.
    pub async fn len(&self) -> Result<usize> {
        Ok(self
            .driver
            .run_js("return window.localStorage.length;", None)
            .await?
            .as_u64()
            .unwrap_or(0) as usize)
    }

    pub async fn is_empty(&self) -> Result<bool> {
        Ok(self.len().await? == 0)
    }

    /// Python: `.items()` as `{key: value}`.
    pub async fn items(&self) -> Result<Map<String, Value>> {
        let v = self
            .driver
            .run_js("var ls = window.localStorage, items = {}; for (var i = 0, k; i < ls.length; ++i) items[k = ls.key(i)] = ls.getItem(k); return items;", None)
            .await?;
        Ok(v.as_object().cloned().unwrap_or_default())
    }

    /// Python: `.keys()`.
    pub async fn keys(&self) -> Result<Vec<String>> {
        let v = self
            .driver
            .run_js("var ls = window.localStorage, keys = []; for (var i = 0; i < ls.length; ++i) keys[i] = ls.key(i); return keys;", None)
            .await?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|k| k.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Python: `.get_item(key)`.
    pub async fn get_item(&self, key: &str) -> Result<Option<String>> {
        let v = self
            .driver
            .run_js(
                "return window.localStorage.getItem(args.key);",
                Some(&json!({"key": key})),
            )
            .await?;
        Ok(v.as_str().map(String::from))
    }

    /// Python: `.set_item(key, value)`.
    pub async fn set_item(&self, key: &str, value: &str) -> Result<()> {
        self.driver
            .run_js(
                "window.localStorage.setItem(args.key, args.value);",
                Some(&json!({"key": key, "value": value})),
            )
            .await?;
        Ok(())
    }

    /// Python: `.has_item(key)`.
    pub async fn has_item(&self, key: &str) -> Result<bool> {
        Ok(self.keys().await?.iter().any(|k| k == key))
    }

    /// Python: `.remove_item(key)`.
    pub async fn remove_item(&self, key: &str) -> Result<()> {
        self.driver
            .run_js(
                "window.localStorage.removeItem(args.key);",
                Some(&json!({"key": key})),
            )
            .await?;
        Ok(())
    }

    /// Python: `.clear()`.
    pub async fn clear(&self) -> Result<()> {
        self.driver
            .run_js("window.localStorage.clear();", None)
            .await?;
        Ok(())
    }
}
