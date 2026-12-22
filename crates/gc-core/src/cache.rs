//! Python: `cache.py`, `cache_storage.py`, `dontcache.py`.
//!
//! Layout is byte-compatible with Python cache folders:
//! `{cache_dir}/{fn_name}/{md5(json.dumps(key))}.json`.

use crate::par::bounded_map;
use async_trait::async_trait;
use gc_utils::{bt, py_json_dumps, Error, Result};
use md5::{Digest, Md5};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime};

static CACHE_DIR: RwLock<Option<String>> = RwLock::new(None);
static CREATED_FNS: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const READ_CONCURRENCY: usize = 64;

/// Python: `DontCache(result)` — returned from a scraper to delete the cache entry
/// and hand the inner value to the caller.
#[derive(Debug, Clone)]
pub struct DontCache<T>(pub T);

/// Python: `cache=True | False | "REFRESH"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheMode {
    #[default]
    Off,
    /// Read from and write to the cache.
    On,
    /// Skip reading, always write (`Cache.REFRESH`).
    Refresh,
}

impl From<bool> for CacheMode {
    fn from(b: bool) -> Self {
        if b {
            CacheMode::On
        } else {
            CacheMode::Off
        }
    }
}

/// Python: `cache_storage` protocol (`get/put/delete`).
#[async_trait]
pub trait CacheStorage: Send + Sync {
    /// `Some(value)` on a hit (the value itself may be `null`); `None` on miss/expired.
    async fn get(
        &self,
        fn_name: &str,
        key: &Value,
        expires_in: Option<Duration>,
    ) -> Result<Option<Value>>;
    async fn put(&self, fn_name: &str, key: &Value, data: &Value) -> Result<()>;
    async fn delete(&self, fn_name: &str, key: &Value) -> Result<()>;
}

/// Python: `FileCacheStorage` (default).
#[derive(Debug, Default, Clone, Copy)]
pub struct FileCacheStorage;

#[async_trait]
impl CacheStorage for FileCacheStorage {
    async fn get(
        &self,
        fn_name: &str,
        key: &Value,
        expires_in: Option<Duration>,
    ) -> Result<Option<Value>> {
        let path = cache_path(fn_name, key);
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            return Ok(None);
        }
        if let Some(ttl) = expires_in {
            if Cache::is_item_older_than(fn_name, key, ttl).await? {
                Cache::delete(fn_name, key).await?;
                return Ok(None);
            }
        }
        Ok(read_checked(&path).await)
    }
    async fn put(&self, fn_name: &str, key: &Value, data: &Value) -> Result<()> {
        Cache::put(fn_name, key, data).await
    }
    async fn delete(&self, fn_name: &str, key: &Value) -> Result<()> {
        Cache::delete(fn_name, key).await
    }
}

fn dir_string() -> String {
    CACHE_DIR
        .read()
        .unwrap()
        .clone()
        .unwrap_or_else(|| "cache/".to_string())
}

fn hash_of(key: &Value) -> String {
    let digest = Md5::digest(py_json_dumps(key).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn fn_dir(fn_name: &str) -> PathBuf {
    PathBuf::from(format!("{}{}/", dir_string(), fn_name))
}

fn cache_path(fn_name: &str, key: &Value) -> PathBuf {
    fn_dir(fn_name).join(format!("{}.json", hash_of(key)))
}

fn path_from_hash(fn_name: &str, hash: &str) -> PathBuf {
    fn_dir(fn_name).join(format!("{hash}.json"))
}

/// Entries up to this size are read/written inline (a stat or a tiny read/write takes a few µs; hopping to tokio's
/// blocking pool costs ~40 µs, which dominated single lookups in `BENCHMARKS.md`). Bigger ones, and every
/// directory scan or batch, still go through `tokio::fs` so the runtime is never held for long.
const INLINE_MAX: u64 = 32 * 1024;

/// Inline read of a small entry; `None` = missing or corrupted (the file is deleted, like `read_checked`).
fn read_checked_inline(path: &PathBuf) -> Option<Value> {
    match std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    {
        Some(v) => Some(v),
        None => {
            let _ = std::fs::remove_file(path);
            None
        }
    }
}

/// Read + parse. Corrupted/missing files are deleted and reported as `None`.
async fn read_checked(path: &PathBuf) -> Option<Value> {
    match tokio::fs::read(path).await {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => Some(v),
            Err(_) => {
                remove(path).await;
                None
            }
        },
        Err(_) => {
            remove(path).await;
            None
        }
    }
}

async fn remove(path: &PathBuf) {
    let _ = tokio::fs::remove_file(path).await;
}

async fn ensure_dirs(fn_name: &str) -> Result<()> {
    let first = {
        let mut g = CREATED_FNS.lock().unwrap();
        g.get_or_insert_with(HashSet::new)
            .insert(fn_name.to_string())
    };
    if first {
        tokio::fs::create_dir_all(fn_dir(fn_name)).await?;
    }
    Ok(())
}

/// Atomic write (temp file + rename) so a Ctrl-C never leaves a half-written entry.
async fn write_json_atomic(data: &Value, path: &PathBuf) -> Result<()> {
    let body = py_json_dumps(data);
    let tmp = path.with_extension(format!(
        "tmp{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if body.len() as u64 <= INLINE_MAX {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, path)?;
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&tmp, body).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

fn is_affirmative(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "true" | "yes" | "y" | "1" | "yeah" | "yep" | "sure" | "ok" | "okay" | "affirmative" | "t"
    )
}
fn is_negative(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "false" | "no" | "n" | "0" | "nah" | "nope" | "never" | "negative" | "f"
    )
}
fn pluralize(word: &str, n: usize) -> String {
    if n <= 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

/// Python: `Cache` (static API).
pub struct Cache;

impl Cache {
    /// Python: `Cache.REFRESH`
    pub const REFRESH: CacheMode = CacheMode::Refresh;

    /// Python: `Cache.set_cache_directory(folder)`
    pub fn set_cache_directory(folder: &str) {
        *CACHE_DIR.write().unwrap() = Some(format!("{}/", folder.trim_end_matches('/')));
        // `Sitemap` lives in gc-request (which gc-core depends on) and writes the same `sitemap/` namespace.
        gc_request::sitemap::set_cache_directory(folder);
        *CREATED_FNS.lock().unwrap() = None;
    }

    /// Python: `Cache.cache_directory`
    pub fn cache_directory() -> String {
        dir_string()
    }

    /// Python: `Cache.hash(data)` — md5 of `json.dumps(data)`.
    pub fn hash(data: &Value) -> String {
        hash_of(data)
    }

    /// Path of the cache file for a key (no I/O).
    pub fn path(fn_name: &str, key: &Value) -> PathBuf {
        cache_path(fn_name, key)
    }

    /// Python: `Cache.generate_cache_path_from_hash`
    pub fn generate_cache_path_from_hash(fn_name: &str, hash: &str) -> PathBuf {
        path_from_hash(fn_name, hash)
    }

    /// Python: `Cache.put(func, key_data, data)`
    pub async fn put(fn_name: &str, key: &Value, data: &Value) -> Result<()> {
        ensure_dirs(fn_name).await?;
        write_json_atomic(data, &cache_path(fn_name, key)).await
    }

    /// Python: `Cache.has(func, key_data)`
    pub async fn has(fn_name: &str, key: &Value) -> Result<bool> {
        ensure_dirs(fn_name).await?;
        Ok(std::fs::metadata(cache_path(fn_name, key)).is_ok())
    }

    /// Python: `Cache.get(func, key_data, raise_exception=True)`.
    /// A JSON array key is treated as a list of keys (Python resolves this user error
    /// by calling `get_items`). Missing -> `Error::CacheMiss`.
    pub async fn get(fn_name: &str, key: &Value) -> Result<Value> {
        match Self::get_optional(fn_name, key).await? {
            Some(v) => Ok(v),
            None => Err(Error::CacheMiss(
                cache_path(fn_name, key).display().to_string(),
            )),
        }
    }

    /// Python: `Cache.get(func, key_data, raise_exception=False)`.
    pub async fn get_optional(fn_name: &str, key: &Value) -> Result<Option<Value>> {
        if let Value::Array(items) = key {
            let r = Self::get_items(fn_name, Some(items), None).await?;
            return Ok(Some(Value::Array(
                r.into_iter().map(|o| o.unwrap_or(Value::Null)).collect(),
            )));
        }
        ensure_dirs(fn_name).await?;
        let path = cache_path(fn_name, key);
        match std::fs::metadata(&path) {
            Ok(m) if m.len() <= INLINE_MAX => Ok(read_checked_inline(&path)),
            Ok(_) => Ok(read_checked(&path).await),
            Err(_) => Ok(None),
        }
    }

    /// Python: `Cache.get_item_by_hash(func, hash, raise_exception=True)`
    pub async fn get_item_by_hash(fn_name: &str, hash: &str) -> Result<Value> {
        ensure_dirs(fn_name).await?;
        let path = path_from_hash(fn_name, hash);
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            if let Some(v) = read_checked(&path).await {
                return Ok(v);
            }
        }
        Err(Error::CacheMiss(path.display().to_string()))
    }

    /// Python: `Cache.get_items_hashes(func, items=None)`. `None` lists the folder (sorted).
    pub async fn get_items_hashes(fn_name: &str, items: Option<&[Value]>) -> Result<Vec<String>> {
        match items {
            Some(items) => Ok(items.iter().map(hash_of).collect()),
            None => {
                let mut out = Vec::new();
                let mut rd = match tokio::fs::read_dir(fn_dir(fn_name)).await {
                    Ok(rd) => rd,
                    Err(_) => return Ok(out),
                };
                while let Some(e) = rd.next_entry().await? {
                    if let Some(h) = e.file_name().to_string_lossy().strip_suffix(".json") {
                        out.push(h.to_string());
                    }
                }
                out.sort();
                Ok(out)
            }
        }
    }

    async fn read_many(paths: Vec<PathBuf>) -> Result<Vec<Option<Value>>> {
        bounded_map(paths, READ_CONCURRENCY, |p| async move {
            Ok(read_checked(&p).await)
        })
        .await
    }

    /// Python: `Cache.get_items(func, items=None, max=None)`. Corrupted entries yield `None`.
    pub async fn get_items(
        fn_name: &str,
        items: Option<&[Value]>,
        max: Option<usize>,
    ) -> Result<Vec<Option<Value>>> {
        let mut hashes = Self::get_items_hashes(fn_name, items).await?;
        if let Some(m) = max {
            hashes.truncate(m);
        }
        Self::read_many(hashes.iter().map(|h| path_from_hash(fn_name, h)).collect()).await
    }

    /// Python: `Cache.get_random_items(func, n=5)`; `n=None` shuffles everything.
    pub async fn get_random_items(fn_name: &str, n: Option<usize>) -> Result<Vec<Option<Value>>> {
        use rand::seq::{IndexedRandom, SliceRandom};
        let mut hashes = Self::get_items_hashes(fn_name, None).await?;
        let mut rng = rand::rng();
        match n {
            Some(n) => {
                if n > hashes.len() {
                    return Err(Error::Value(
                        "Sample larger than population or is negative".into(),
                    ));
                }
                hashes = hashes.choose_multiple(&mut rng, n).cloned().collect();
            }
            None => hashes.shuffle(&mut rng),
        }
        Self::read_many(hashes.iter().map(|h| path_from_hash(fn_name, h)).collect()).await
    }

    /// Python: `Cache.delete_corrupted_items(func)`; returns the number removed.
    pub async fn delete_corrupted_items(fn_name: &str) -> Result<usize> {
        let hashes = Self::get_items_hashes(fn_name, None).await?;
        let flags = bounded_map(
            hashes.iter().map(|h| path_from_hash(fn_name, h)).collect(),
            READ_CONCURRENCY,
            |p: PathBuf| async move {
                let ok = matches!(tokio::fs::read(&p).await, Ok(b) if serde_json::from_slice::<Value>(&b).is_ok());
                if !ok {
                    remove(&p).await;
                }
                Ok(usize::from(!ok))
            },
        )
        .await?;
        let n: usize = flags.into_iter().sum();
        if n > 0 {
            println!("Deleted {n} corrupted {}", pluralize("item", n));
        } else {
            println!("No corrupted items found");
        }
        Ok(n)
    }

    /// Python: `Cache.is_item_older_than(func, key_data, ...)`. `Err(CacheMiss)` if absent.
    pub async fn is_item_older_than(fn_name: &str, key: &Value, age: Duration) -> Result<bool> {
        ensure_dirs(fn_name).await?;
        let path = cache_path(fn_name, key);
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|_| Error::CacheMiss(path.display().to_string()))?;
        let elapsed = SystemTime::now()
            .duration_since(meta.modified()?)
            .unwrap_or(Duration::ZERO);
        Ok(elapsed > age)
    }

    /// Python: `Cache.delete(func, key_data)`
    pub async fn delete(fn_name: &str, key: &Value) -> Result<()> {
        ensure_dirs(fn_name).await?;
        remove(&cache_path(fn_name, key)).await;
        Ok(())
    }

    /// Python: `Cache.delete_items(func, items)`; returns `len(items)` like Python.
    pub async fn delete_items(fn_name: &str, items: &[Value]) -> Result<usize> {
        let hashes = Self::get_items_hashes(fn_name, Some(items)).await?;
        Self::delete_items_by_hashes(fn_name, &hashes).await
    }

    /// Python: `Cache.delete_items_by_hashes(func, hashes)`
    pub async fn delete_items_by_hashes(fn_name: &str, hashes: &[String]) -> Result<usize> {
        let paths: Vec<PathBuf> = hashes.iter().map(|h| path_from_hash(fn_name, h)).collect();
        bounded_map(paths, READ_CONCURRENCY, |p: PathBuf| async move {
            remove(&p).await;
            Ok(())
        })
        .await?;
        Ok(hashes.len())
    }

    /// Python: `Cache.clear(func=None)`
    pub async fn clear(fn_name: Option<&str>) -> Result<()> {
        match fn_name {
            Some(f) => {
                let _ = tokio::fs::remove_dir_all(fn_dir(f)).await;
                if let Some(s) = CREATED_FNS.lock().unwrap().as_mut() {
                    s.remove(f);
                }
            }
            None => {
                let _ = tokio::fs::remove_dir_all(dir_string()).await;
                *CREATED_FNS.lock().unwrap() = None;
            }
        }
        Ok(())
    }

    /// Python: `Cache.filter_items_in_cache(func, items)`
    pub async fn filter_items_in_cache(fn_name: &str, items: &[Value]) -> Result<Vec<Value>> {
        let cached: HashSet<String> = Self::get_items_hashes(fn_name, None)
            .await?
            .into_iter()
            .collect();
        Ok(items
            .iter()
            .filter(|i| cached.contains(&hash_of(i)))
            .cloned()
            .collect())
    }

    /// Python: `Cache.filter_items_not_in_cache(func, items)`
    pub async fn filter_items_not_in_cache(fn_name: &str, items: &[Value]) -> Result<Vec<Value>> {
        let cached: HashSet<String> = Self::get_items_hashes(fn_name, None)
            .await?
            .into_iter()
            .collect();
        Ok(items
            .iter()
            .filter(|i| !cached.contains(&hash_of(i)))
            .cloned()
            .collect())
    }

    /// Python: `Cache.get_cached_items_count(func)`
    pub async fn get_cached_items_count(fn_name: &str) -> Result<usize> {
        Ok(Self::get_items_hashes(fn_name, None).await?.len())
    }

    /// Python: `Cache.print_cached_items_count(func)`
    pub async fn print_cached_items_count(fn_name: &str) -> Result<usize> {
        let n = Self::get_cached_items_count(fn_name).await?;
        println!("Number of cached items for {fn_name}: {n}");
        Ok(n)
    }

    /// Python: `Cache.delete_items_by_filter(func, should_delete_item, items=None)`.
    /// `should_delete(key, data)` — `key` is the item (or the hash when `items` is `None`).
    /// Writes the candidates to `items_to_be_deleted.json` and asks `Y/n` on stdin.
    pub async fn delete_items_by_filter(
        fn_name: &str,
        should_delete: impl Fn(&Value, &Value) -> bool,
        items: Option<&[Value]>,
    ) -> Result<usize> {
        let mut doomed: Vec<Value> = Vec::new();
        match items {
            None => {
                for h in Self::get_items_hashes(fn_name, None).await? {
                    if let Ok(data) = Self::get_item_by_hash(fn_name, &h).await {
                        let key = Value::String(h);
                        if should_delete(&key, &data) {
                            doomed.push(key);
                        }
                    }
                }
            }
            Some(items) => {
                for key in Self::filter_items_in_cache(fn_name, items).await? {
                    if let Ok(data) = Self::get(fn_name, &key).await {
                        if should_delete(&key, &data) {
                            doomed.push(key);
                        }
                    }
                }
            }
        }
        if doomed.is_empty() {
            println!("No items were deleted");
            return Ok(0);
        }
        let path = if bt::get_output_directory() == "output/" {
            "./output/items_to_be_deleted.json".to_string()
        } else {
            bt::get_output_path("items_to_be_deleted.json")
        };
        let arr = Value::Array(doomed.clone());
        let p2 = path.clone();
        tokio::task::spawn_blocking(move || bt::write_json(&arr, &p2, false))
            .await
            .map_err(|e| Error::Runtime(e.to_string()))??;
        let count = doomed.len();
        loop {
            let q = format!("Should we delete {count} items in {path}? (Y/n): ");
            let ans = tokio::task::spawn_blocking(move || gc_utils::prompt::beep_input(&q, false))
                .await
                .map_err(|e| Error::Runtime(e.to_string()))?;
            match ans {
                Some(a) if is_affirmative(&a) => {
                    println!("Deleting {count} {}...", pluralize("item", count));
                    if items.is_some() {
                        Self::delete_items(fn_name, &doomed).await?;
                    } else {
                        let hs: Vec<String> = doomed
                            .iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect();
                        Self::delete_items_by_hashes(fn_name, &hs).await?;
                    }
                    break;
                }
                // Python raises EOFError on closed stdin; we treat it as "no".
                None => {
                    println!("No items were deleted");
                    break;
                }
                Some(a) if is_negative(&a) => {
                    println!("No items were deleted");
                    break;
                }
                Some(_) => {}
            }
        }
        Ok(count)
    }
}
