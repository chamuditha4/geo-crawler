//! Python: `botasaurus_driver/profile.py` — `profiles.json` in the current directory, one entry per profile.
//! The file format matches Python's (`json.dump(indent=4)`), so profile files are interchangeable.

use gc_utils::{Error, Result};
use rand::seq::SliceRandom;
use serde::Serialize;
use serde_json::{Map, Value};
use std::path::PathBuf;

fn path() -> Result<PathBuf> {
    Ok(std::env::current_dir()?.join("profiles.json"))
}

/// Python: `datetime.now().isoformat()`.
fn now() -> String {
    chrono::Local::now()
        .format("%Y-%m-%dT%H:%M:%S%.6f")
        .to_string()
}

fn load() -> Result<Map<String, Value>> {
    let p = path()?;
    if !p.exists() {
        commit(&Map::new())?;
    }
    match serde_json::from_str::<Value>(&std::fs::read_to_string(&p)?)? {
        Value::Object(m) => Ok(m),
        _ => Err(Error::Value(
            "profiles.json must contain a JSON object".into(),
        )),
    }
}

/// `json.dump(data, f, indent=4)` as Python writes it: four-space indent, `ensure_ascii=True`.
fn to_python_json(data: &Map<String, Value>) -> String {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    data.serialize(&mut ser)
        .expect("a JSON map always serialises");
    // Non-ASCII becomes `\uXXXX` (surrogate pairs above the BMP). serde_json only emits raw non-ASCII inside
    // strings, so escaping per character is safe.
    let text = String::from_utf8(buf).expect("serde_json emits UTF-8");
    let mut ascii = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            ascii.push(c);
        } else {
            let mut units = [0u16; 2];
            for u in c.encode_utf16(&mut units) {
                ascii.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    ascii
}

fn commit(data: &Map<String, Value>) -> Result<()> {
    // Write via a temp file so a crash never leaves a half-written profiles.json.
    let p = path()?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, to_python_json(data))?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

/// Python: `Profiles` (static API).
pub struct Profiles;

impl Profiles {
    /// Python: `Profiles.get_profile(profile)`.
    pub fn get_profile(profile: &str) -> Result<Option<Value>> {
        Ok(load()?.get(profile).cloned())
    }

    /// Python: `Profiles.get_profiles(random=False)` — oldest first, or shuffled.
    pub fn get_profiles(random: bool) -> Result<Vec<Value>> {
        let mut data: Vec<Value> = load()?.into_values().collect();
        if random {
            data.shuffle(&mut rand::rng());
        } else if data.first().is_some_and(|d| d.get("created_at").is_some()) {
            let key = |v: &Value| {
                v["created_at"].as_str().and_then(|s| {
                    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok()
                })
            };
            data.sort_by_key(key);
        }
        Ok(data)
    }

    /// Python: `Profiles.set_profile(profile, data)` — adds `profile_id`, `created_at` and `updated_at`.
    pub fn set_profile(profile: &str, data: Map<String, Value>) -> Result<()> {
        let mut all = load()?;
        let mut value = data;
        value
            .entry("created_at")
            .or_insert_with(|| Value::String(now()));
        value.insert("updated_at".into(), Value::String(now()));
        let mut entry = Map::new();
        entry.insert("profile_id".into(), Value::String(profile.to_string()));
        entry.extend(value);
        all.insert(profile.to_string(), Value::Object(entry));
        commit(&all)
    }

    /// Python: `Profiles.delete_profile(profile)`.
    pub fn delete_profile(profile: &str) -> Result<()> {
        let mut all = load()?;
        if all.remove(profile).is_some() {
            commit(&all)?;
        }
        Ok(())
    }
}

/// Python: `Profile(profile)` — a dict view of one profile; every change is written to `profiles.json`.
#[derive(Debug, Clone)]
pub struct Profile {
    name: String,
    data: Map<String, Value>,
}

impl Profile {
    /// Python: `Profile(profile)` (`profile_id` is always included).
    pub fn open(name: &str) -> Result<Profile> {
        let mut data = Map::new();
        data.insert("profile_id".into(), Value::String(name.to_string()));
        if let Some(Value::Object(m)) = load()?.get(name) {
            data.extend(m.clone());
        }
        Ok(Profile {
            name: name.to_string(),
            data,
        })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.data.get(key)
    }

    pub fn data(&self) -> &Map<String, Value> {
        &self.data
    }

    fn save(&mut self) -> Result<()> {
        let mut all = load()?;
        all.insert(self.name.clone(), Value::Object(self.data.clone()));
        commit(&all)
    }

    /// Python: `profile[key] = value`.
    pub fn set(&mut self, key: &str, value: Value) -> Result<()> {
        self.data.insert(key.to_string(), value);
        self.data
            .entry("created_at")
            .or_insert_with(|| Value::String(now()));
        self.data.insert("updated_at".into(), Value::String(now()));
        self.save()
    }

    /// Python: `del profile[key]` / `profile.pop(key)`.
    pub fn remove(&mut self, key: &str) -> Result<Option<Value>> {
        let v = self.data.remove(key);
        self.save()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_ensure_ascii_and_indent_four() {
        let mut inner = Map::new();
        inner.insert("s".into(), Value::String("é😀".into()));
        let mut m = Map::new();
        m.insert("p".into(), Value::Object(inner));
        let text = to_python_json(&m);
        assert_eq!(
            text,
            "{\n    \"p\": {\n        \"s\": \"\\u00e9\\ud83d\\ude00\"\n    }\n}"
        );
    }
}
