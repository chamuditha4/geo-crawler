//! Python: `botasaurus/local_storage.py` — a tiny JSON-file key/value store (`local_storage.json`).

use crate::{Error, Result};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// JSON-backed storage. Every write is committed to disk (written atomically).
#[derive(Debug, Clone)]
pub struct LocalStorage {
    path: PathBuf,
}

impl Default for LocalStorage {
    fn default() -> Self {
        Self::at("local_storage.json")
    }
}

impl LocalStorage {
    /// Python: `LocalStorage` in the current directory (`local_storage.json`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Store in a specific file.
    pub fn at(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
        }
    }

    fn load(&self) -> Result<Map<String, Value>> {
        match std::fs::read_to_string(&self.path) {
            Ok(t) if t.trim().is_empty() => Ok(Map::new()),
            Ok(t) => match serde_json::from_str::<Value>(&t)? {
                Value::Object(m) => Ok(m),
                _ => Err(Error::Value(format!(
                    "{} does not contain a JSON object",
                    self.path.display()
                ))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn commit(&self, m: &Map<String, Value>) -> Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            crate::py_json_dumps_indent(&Value::Object(m.clone()), 4),
        )?;
        std::fs::rename(tmp, &self.path)?;
        Ok(())
    }

    /// Python: `get_item(key, default=None)`.
    pub fn get_item(&self, key: &str, default: Value) -> Result<Value> {
        Ok(self.load()?.get(key).cloned().unwrap_or(default))
    }
    /// Python: `set_item(key, value)`.
    pub fn set_item(&self, key: &str, value: Value) -> Result<()> {
        let mut m = self.load()?;
        m.insert(key.to_string(), value);
        self.commit(&m)
    }
    /// Python: `remove_item(key)`.
    pub fn remove_item(&self, key: &str) -> Result<()> {
        let mut m = self.load()?;
        if m.remove(key).is_some() {
            self.commit(&m)?;
        }
        Ok(())
    }
    /// Python: `items()`.
    pub fn items(&self) -> Result<Map<String, Value>> {
        self.load()
    }
    /// Python: `clear()`.
    pub fn clear(&self) -> Result<()> {
        if self.path.is_file() {
            std::fs::remove_file(&self.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roundtrip_and_python_format() {
        let d = tempfile::tempdir().unwrap();
        let s = LocalStorage::at(d.path().join("ls.json"));
        assert_eq!(s.get_item("a", json!("dflt")).unwrap(), "dflt");
        s.set_item("a", json!({"é": [1, 2.5]})).unwrap();
        s.set_item("b", json!(null)).unwrap();
        assert_eq!(
            s.get_item("a", Value::Null).unwrap(),
            json!({"é": [1, 2.5]})
        );
        // json.dump(indent=4) of Python, ensure_ascii
        assert_eq!(std::fs::read_to_string(d.path().join("ls.json")).unwrap(), "{\n    \"a\": {\n        \"\\u00e9\": [\n            1,\n            2.5\n        ]\n    },\n    \"b\": null\n}");
        s.remove_item("a").unwrap();
        assert_eq!(s.items().unwrap().len(), 1);
        s.clear().unwrap();
        assert!(s.items().unwrap().is_empty());
    }
}
