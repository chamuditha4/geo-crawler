//! Task results on disk, in botasaurus_server's layout: `task_results/tasks/<id>.json` (a task's result, or its traceback),
//! `task_results/tasks/<id>.ndjson` (an "All Task"'s merged results) and `task_results/cache/<scraper>-<sha256>.json`.

use gc_utils::py_json_dumps;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `json.dumps(data, sort_keys=True)`.
fn dumps_sorted(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&m[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            other => other.clone(),
        }
    }
    py_json_dumps(&sort(v))
}

/// `create_cache_key(scraper_name, data)`.
pub fn cache_key(scraper_name: &str, data: &Value) -> String {
    format!(
        "{scraper_name}-{}.json",
        sha256_hex(dumps_sorted(data).as_bytes())
    )
}

#[derive(Debug, Clone)]
pub struct TaskResults {
    pub tasks: PathBuf,
    pub cache: PathBuf,
}

impl TaskResults {
    pub fn new(root: &Path) -> std::io::Result<Self> {
        let r = TaskResults {
            tasks: root.join("task_results").join("tasks"),
            cache: root.join("task_results").join("cache"),
        };
        std::fs::create_dir_all(&r.tasks)?;
        std::fs::create_dir_all(&r.cache)?;
        Ok(r)
    }

    fn json_path(&self, id: i64) -> PathBuf {
        self.tasks.join(format!("{id}.json"))
    }
    fn nd_path(&self, id: i64) -> PathBuf {
        self.tasks.join(format!("{id}.ndjson"))
    }

    pub fn save_task(&self, id: i64, data: &Value) -> std::io::Result<()> {
        std::fs::write(self.json_path(id), py_json_dumps(data))
    }

    /// The saved result, or `None` if there is no file; an unreadable file is an error message.
    pub fn get_task(&self, id: i64) -> Result<Option<Value>, String> {
        match std::fs::read_to_string(self.json_path(id)) {
            Ok(s) => serde_json::from_str(&s).map(Some).map_err(|_| {
                format!(
                    "Invalid JSON format in file: {}",
                    self.json_path(id).display()
                )
            }),
            Err(_) => Ok(None),
        }
    }

    pub fn delete_task(&self, id: i64) {
        let _ = std::fs::remove_file(self.json_path(id));
    }

    pub fn delete_tasks(&self, ids: &[i64]) {
        for i in ids {
            self.delete_task(*i);
        }
    }

    pub fn get_all_task(&self, id: i64, limit: Option<usize>) -> Option<Vec<Value>> {
        let text = std::fs::read_to_string(self.nd_path(id)).ok()?;
        let mut items = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match serde_json::from_str::<Value>(line) {
                Ok(v) => items.push(v),
                Err(_) => {
                    // Interleaved writes can glue records together as `}{`.
                    for (i, part) in line.split("}{").enumerate() {
                        let fixed = if i % 2 == 0 {
                            format!("{part}}}")
                        } else {
                            format!("{{{part}")
                        };
                        if let Ok(v) = serde_json::from_str::<Value>(&fixed) {
                            items.push(v);
                        }
                    }
                }
            }
            if limit.is_some_and(|l| items.len() >= l) {
                break;
            }
        }
        if let Some(l) = limit {
            items.truncate(l);
        }
        Some(items)
    }

    pub fn append_all_task(&self, id: i64, data: &[Value]) -> std::io::Result<()> {
        use std::io::Write;
        let path = self.nd_path(id);
        if data.is_empty() {
            if !path.exists() {
                std::fs::write(&path, "")?;
            }
            return Ok(());
        }
        let mut body = data
            .iter()
            .map(py_json_dumps)
            .collect::<Vec<_>>()
            .join("\n");
        body.push('\n');
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(body.as_bytes())
    }

    pub fn save_all_task(&self, id: i64, data: &[Value]) -> std::io::Result<()> {
        let mut body: String = data.iter().map(|v| py_json_dumps(v) + "\n").collect();
        body.push('\n');
        std::fs::write(self.nd_path(id), body)
    }

    pub fn delete_all_task(&self, id: i64) {
        let _ = std::fs::remove_file(self.nd_path(id));
    }

    pub fn get_tasks(&self, ids: &[i64]) -> Vec<Value> {
        ids.iter()
            .map(|i| self.get_task(*i).ok().flatten().unwrap_or(Value::Null))
            .collect()
    }

    // ---- cache
    pub fn save_cached_task(
        &self,
        scraper_name: &str,
        data: &Value,
        result: &Value,
    ) -> std::io::Result<()> {
        std::fs::write(
            self.cache.join(cache_key(scraper_name, data)),
            py_json_dumps(result),
        )
    }

    pub fn get_cached(&self, scraper_name: &str, data: &Value) -> Option<Value> {
        let s = std::fs::read_to_string(self.cache.join(cache_key(scraper_name, data))).ok()?;
        serde_json::from_str(&s).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1000]),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
    }

    #[test]
    fn cache_keys_sort_object_keys_like_python() {
        // python: sha256(json.dumps({"a": 1, "b": [1, "é"]}, sort_keys=True).encode()).hexdigest()
        let k = cache_key("s", &json!({"b": [1, "é"], "a": 1}));
        assert!(k.starts_with("s-") && k.ends_with(".json") && k.len() == 2 + 64 + 5);
        assert_eq!(k, cache_key("s", &json!({"a": 1, "b": [1, "é"]})));
    }

    #[test]
    fn files_roundtrip_and_repair_glued_lines() {
        let d = tempfile::tempdir().unwrap();
        let r = TaskResults::new(d.path()).unwrap();
        r.save_task(1, &json!([{"a": 1}])).unwrap();
        assert_eq!(r.get_task(1).unwrap(), Some(json!([{"a": 1}])));
        assert_eq!(r.get_task(2).unwrap(), None);
        r.append_all_task(5, &[json!({"x": 1}), json!({"x": 2})])
            .unwrap();
        r.append_all_task(5, &[json!({"x": 3})]).unwrap();
        assert_eq!(r.get_all_task(5, None).unwrap().len(), 3);
        assert_eq!(r.get_all_task(5, Some(2)).unwrap().len(), 2);
        std::fs::write(r.tasks.join("6.ndjson"), "{\"a\": 1}{\"b\": 2}\n").unwrap();
        assert_eq!(
            r.get_all_task(6, None).unwrap(),
            vec![json!({"a": 1}), json!({"b": 2})]
        );
        r.delete_task(1);
        assert_eq!(r.get_task(1).unwrap(), None);
    }
}
