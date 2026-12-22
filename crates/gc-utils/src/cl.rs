//! Data cleaners. Python: `botasaurus/cl.py` (`from botasaurus import cl`).
//!
//! Behaviour is pinned by golden tests generated from the real Python functions
//! (`tests/fixtures/gen/gen_cl.py` -> `tests/fixtures/cl_golden.json`).

use crate::{Error, Result, Soup};
use regex::Regex;
use serde_json::{Map, Number, Value};
use std::sync::OnceLock;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

// ---------- case conversion ----------

/// Python: `str.isupper()` — at least one cased char and no lowercase ones.
fn py_isupper(s: &str) -> bool {
    let mut cased = false;
    for c in s.chars() {
        if c.is_lowercase() {
            return false;
        }
        if c.is_uppercase() {
            cased = true;
        }
    }
    cased
}

/// Python: `cl.snakecase(string, keep_together=None)`.
pub fn snakecase(string: &str, keep_together: &[&str]) -> String {
    static NONWORD: OnceLock<Regex> = OnceLock::new();
    static CAPS: OnceLock<Regex> = OnceLock::new();
    static DIGITS: OnceLock<Regex> = OnceLock::new();
    static REPEAT: OnceLock<Regex> = OnceLock::new();
    if string.is_empty() {
        return String::new();
    }
    let leading = string.starts_with('_');
    let trailing = string.ends_with('_');
    let mut s = if py_isupper(string) {
        string.to_lowercase()
    } else {
        string.to_string()
    };
    for keep in keep_together {
        s = s.replace(keep, &format!("_{}_", keep.to_lowercase()));
    }
    let s = re(&NONWORD, r"\W").replace_all(&s, "_").into_owned();
    let s = re(&CAPS, r"([A-Z]|\d+)")
        .replace_all(&s, "_${1}")
        .into_owned();
    let s = re(&DIGITS, r"(\d+)")
        .replace_all(&s, "${1}_")
        .to_lowercase();
    let mut s = re(&REPEAT, r"_{2,}").replace_all(&s, "_").into_owned();
    if !leading && s.starts_with('_') {
        s.remove(0);
    }
    if !trailing && s.ends_with('_') {
        s.pop();
    }
    s
}

/// Python: `cl.camelcase(string)`.
pub fn camelcase(string: &str) -> String {
    if string.is_empty() {
        return String::new();
    }
    let joined: String = snakecase(string, &[])
        .split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            let first = c
                .next()
                .map(|f| f.to_uppercase().collect::<String>())
                .unwrap_or_default();
            format!("{first}{}", c.as_str().to_lowercase())
        })
        .collect();
    let mut c = joined.chars();
    match c.next() {
        Some(f) => format!("{}{}", f.to_lowercase(), c.as_str()),
        None => String::new(),
    }
}

fn map_keys(v: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(|x| map_keys(x, f)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (f(k), map_keys(x, f))).collect()),
        other => other.clone(),
    }
}

/// Python: `cl.snakecase_keys(data)`.
pub fn snakecase_keys(data: &Value) -> Value {
    map_keys(data, &|k| snakecase(k, &[]))
}

/// Python: `cl.camelcase_keys(data)`.
pub fn camelcase_keys(data: &Value) -> Value {
    map_keys(data, &camelcase)
}

// ---------- select ----------

/// A path element for [`select`]: an object key or a list index (negative counts from the end).
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Name(String),
    Index(i64),
}

impl From<&str> for Key {
    fn from(s: &str) -> Self {
        Key::Name(s.into())
    }
}
impl From<String> for Key {
    fn from(s: String) -> Self {
        Key::Name(s)
    }
}
impl From<i64> for Key {
    fn from(i: i64) -> Self {
        Key::Index(i)
    }
}
impl From<i32> for Key {
    fn from(i: i32) -> Self {
        Key::Index(i64::from(i))
    }
}

/// Options of [`select`] (`default`, `max_depth`, `map_data`, `filter_func`).
#[derive(Default)]
pub struct SelectOpts<'a> {
    pub default: Option<Value>,
    pub max_depth: Option<usize>,
    pub map_data: Option<&'a dyn Fn(&Value) -> Value>,
    pub filter: Option<&'a dyn Fn(&Value) -> bool>,
}

fn search(data: &Value, keys: &[Key], depth: usize, o: &SelectOpts) -> Option<Value> {
    if keys.is_empty() || o.max_depth.is_some_and(|m| depth > m) {
        return None;
    }
    let (cur, rest) = (&keys[0], &keys[1..]);
    match data {
        Value::Object(m) => {
            for (k, v) in m {
                if matches!(cur, Key::Name(n) if n == k) {
                    if rest.is_empty() {
                        if o.filter.is_none_or(|f| f(v)) {
                            return Some(v.clone());
                        }
                    } else {
                        // Python returns here even when the nested search finds nothing.
                        return search(v, rest, depth + 1, o);
                    }
                }
                if let Some(r) = search(v, keys, depth + 1, o) {
                    return Some(r);
                }
            }
            None
        }
        Value::Array(a) => {
            if let Key::Index(i) = cur {
                let idx = if *i < 0 { *i + a.len() as i64 } else { *i };
                if (0..a.len() as i64).contains(&idx) {
                    let item = &a[idx as usize];
                    if rest.is_empty() {
                        if o.filter.is_none_or(|f| f(item)) {
                            return Some(item.clone());
                        }
                    } else {
                        return search(item, rest, depth + 1, o);
                    }
                }
                None
            } else {
                for item in a {
                    if let Some(r) = search(item, keys, depth + 1, o) {
                        return Some(r);
                    }
                }
                None
            }
        }
        _ => None,
    }
}

/// Python: `cl.select(data, *keys, default=None, max_depth=None, map_data=None, filter_func=None)` —
/// find the first value reachable by `keys` anywhere in nested JSON.
pub fn select(data: &Value, keys: &[Key], o: &SelectOpts) -> Value {
    let map = |v: &Value| o.map_data.map_or_else(|| v.clone(), |f| f(v));
    if keys.is_empty() {
        return if data.is_null() {
            o.default.clone().unwrap_or(Value::Null)
        } else {
            map(data)
        };
    }
    match search(data, keys, 0, o) {
        Some(v) => map(&v),
        None => o.default.clone().unwrap_or(Value::Null),
    }
}

/// `select` with no options.
pub fn select_path(data: &Value, keys: &[Key]) -> Value {
    select(data, keys, &SelectOpts::default())
}

// ---------- extraction ----------

fn remove_commas(s: &str) -> String {
    s.replace(',', "")
}

/// Zero code points of the Unicode decimal-digit (`Nd`) blocks Python's `\d` / `int()` / `float()` accept.
const DIGIT_ZEROS: &[u32] = &[
    0x0660, 0x06F0, 0x07C0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0x0C66, 0x0CE6, 0x0D66,
    0x0DE6, 0x0E50, 0x0ED0, 0x0F20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90,
    0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
];

/// ASCII-ise Unicode decimal digits (`٣٤` -> `34`) the way Python's number parsing sees them.
fn ascii_digits(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii() {
                return c;
            }
            DIGIT_ZEROS
                .iter()
                .find(|z| (**z..**z + 10).contains(&(c as u32)))
                .and_then(|z| char::from_digit(c as u32 - z, 10))
                .unwrap_or(c)
        })
        .collect()
}

fn num(text: &str) -> Value {
    let text = ascii_digits(text);
    let text = text.as_str();
    if text.contains('.') {
        let f: f64 = text.parse().unwrap_or(0.0);
        // Python `_handle_0`: 0.0 -> 0
        if f == 0.0 {
            Value::from(0)
        } else {
            Number::from_f64(f)
                .map(Value::Number)
                .unwrap_or(Value::Null)
        }
    } else {
        text.parse::<i64>()
            .map(Value::from)
            .or_else(|_| {
                text.parse::<f64>().map(|f| {
                    Number::from_f64(f)
                        .map(Value::Number)
                        .unwrap_or(Value::Null)
                })
            })
            .unwrap_or(Value::Null)
    }
}

/// Python: `cl.extract_numbers(s)` for a string.
pub fn extract_numbers_str(s: &str) -> Vec<Value> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b\d+(?:\.\d+)?\b")
        .find_iter(&remove_commas(s))
        .map(|m| num(m.as_str()))
        .collect()
}

/// Python: `cl.extract_numbers(s)` — strings are scanned, numbers wrapped, anything else gives `[]`.
pub fn extract_numbers(v: &Value) -> Vec<Value> {
    match v {
        Value::String(s) => extract_numbers_str(s),
        Value::Number(n) => vec![if n.as_f64() == Some(0.0) {
            Value::from(0)
        } else {
            v.clone()
        }],
        _ => vec![],
    }
}

/// Python: `cl.extract_number(s)` — the first number, or `null`.
pub fn extract_number(v: &Value) -> Value {
    match v {
        Value::String(s) => extract_numbers_str(s)
            .into_iter()
            .next()
            .unwrap_or(Value::Null),
        Value::Number(_) => extract_numbers(v).remove(0),
        _ => Value::Null,
    }
}

/// Python: `cl.extract_links(s)`.
pub fn extract_links(s: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        r"http[s]?://(?:[a-zA-Z]|[0-9]|[$-_@.&+]|[!*\\(\\),]|(?:%[0-9a-fA-F][0-9a-fA-F]))+",
    )
    .find_iter(s)
    .map(|m| m.as_str().to_string())
    .collect()
}

/// Python: `cl.extract_emails(s)`.
pub fn extract_emails(s: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Z|a-z]{2,}\b")
        .find_iter(s)
        .map(|m| m.as_str().to_string())
        .collect()
}

/// Python: `cl.extract_otps(s)`.
pub fn extract_otps(s: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b\d{4,6}\b")
        .find_iter(s)
        .map(|m| m.as_str().to_string())
        .collect()
}

const USES_PARAMS: &[&str] = &[
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtspu", "sip", "sips",
    "mms", "sftp", "tel",
];

/// `urllib.parse.urlparse` (Python 3.10): (scheme, netloc, path) — query, fragment and `;params` removed.
pub(crate) fn urlparse(link: &str) -> (String, String, String) {
    let mut rest = link;
    let mut scheme = String::new();
    if let Some(i) = rest.find(':') {
        let head = &rest[..i];
        let valid = i > 0
            && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && head
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        let after = &rest[i + 1..];
        // `host:8080` is not a scheme (Python checks that the remainder is not all digits)
        if valid && (after.is_empty() || after.chars().any(|c| !c.is_ascii_digit())) {
            scheme = head.to_ascii_lowercase();
            rest = after;
        }
    }
    let mut netloc = String::new();
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = after[..end].to_string();
        rest = &after[end..];
    }
    let rest = rest.split('#').next().unwrap_or("");
    let rest = rest.split('?').next().unwrap_or("");
    let path = if USES_PARAMS.contains(&scheme.as_str()) && rest.contains(';') {
        let from = rest.rfind('/').unwrap_or(0);
        match rest[from..].find(';') {
            Some(semi) => &rest[..from + semi],
            None => rest,
        }
    } else {
        rest
    };
    (scheme, netloc, path.to_string())
}

/// Python: `cl.extract_path_from_link(link)` (`urlparse(link).path`).
pub fn extract_path_from_link(link: &str) -> String {
    urlparse(link).2
}

/// Python: `cl.extract_domain_from_link(link)` (`urlparse(link).netloc`).
pub fn extract_domain_from_link(link: &str) -> String {
    urlparse(link).1
}

/// Python: `cl.is_email_verification_link(link)`.
pub fn is_email_verification_link(link: &str) -> bool {
    let path = extract_path_from_link(link);
    [
        "token", "confirm", "pass", "reset", "otp", "code", "verify", "auth",
    ]
    .iter()
    .any(|t| path.contains(t))
}

/// Python: `cl.extract_email_verification_links(s)`.
pub fn extract_email_verification_links(s: &str) -> Vec<String> {
    extract_links(s)
        .into_iter()
        .filter(|l| is_email_verification_link(l))
        .collect()
}

/// Filter for [`extract_ld_json`].
pub enum LdFilter<'a> {
    None,
    /// `filter in ld_json` (the key exists).
    Key(&'a str),
    /// `(key, value)`: `ld_json[key] == value`.
    KeyValue(&'a str, Value),
    Func(&'a dyn Fn(&Value) -> bool),
}

/// Python: `cl.extract_ld_json(soup, filter)` — every `<script type="application/ld+json">` that parses.
pub fn extract_ld_json(soup: &Soup, filter: &LdFilter) -> Vec<Value> {
    let Ok(tags) = soup.select(r#"script[type="application/ld+json"]"#) else {
        return vec![];
    };
    tags.iter()
        .filter_map(|t| serde_json::from_str::<Value>(&t.text()).ok())
        .filter(|ld| match filter {
            LdFilter::None => true,
            LdFilter::Key(k) => ld.get(*k).is_some(),
            LdFilter::KeyValue(k, v) => ld.get(*k) == Some(v),
            LdFilter::Func(f) => f(ld),
        })
        .collect()
}

/// Python: `cl.extract_meta_content(soup, property_name)` — `content` of `<meta property="...">`.
pub fn extract_meta_content(soup: &Soup, property_name: &str) -> Option<String> {
    let esc = property_name.replace('\\', "\\\\").replace('"', "\\\"");
    soup.select_one(&format!("meta[property=\"{esc}\"]"))
        .ok()
        .flatten()
        .and_then(|n| n.attr("content"))
}

// ---------- dict / list helpers ----------

/// Python: `cl.wrap_in_dict(data, *args)`.
pub fn wrap_in_dict(data: Option<&Value>, args: &[&str]) -> Option<Value> {
    let mut result = data?.clone();
    if args.is_empty() {
        return None;
    }
    for a in args.iter().rev() {
        result = Value::Object(Map::from_iter([(a.to_string(), result)]));
    }
    Some(result)
}

/// Python: `cl.extract_from_dict(data, *args)`.
pub fn extract_from_dict(data: &Value, keys: &[Key]) -> Value {
    match data {
        Value::Null => Value::Null,
        Value::Object(_) => select_path(data, keys),
        Value::Array(a) => Value::Array(a.iter().map(|d| select_path(d, keys)).collect()),
        _ => Value::Array(vec![]),
    }
}

/// Python: `cl.join_link(link, path=None, query_params=None)`.
pub fn join_link(link: &str, path: Option<&str>, query_params: &[(&str, &str)]) -> String {
    let mut out = match path.filter(|p| !p.is_empty()) {
        Some(p) => format!(
            "{}/{}",
            link.trim_end_matches('/'),
            p.trim_start_matches('/')
        ),
        None => link.to_string(),
    };
    if !query_params.is_empty() {
        let q = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(query_params)
            .finish();
        out = format!("{out}?{q}");
    }
    out
}

/// Python: `cl.join_dicts(*dicts)`.
pub fn join_dicts(dicts: &[Value]) -> Value {
    match dicts.first() {
        None => Value::Object(Map::new()),
        Some(Value::Object(_)) => {
            let mut el = Map::new();
            for d in dicts {
                if let Value::Object(m) = d {
                    for (k, v) in m {
                        el.insert(k.clone(), v.clone());
                    }
                }
            }
            Value::Object(el)
        }
        Some(Value::Array(first)) => Value::Array(
            (0..first.len())
                .map(|i| {
                    let mut el = Map::new();
                    for d in dicts {
                        if let Value::Object(m) = select_path(d, &[Key::Index(i as i64)]) {
                            for (k, v) in m {
                                el.insert(k, v);
                            }
                        }
                    }
                    Value::Object(el)
                })
                .collect(),
        ),
        Some(_) => Value::Object(Map::new()),
    }
}

fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => crate::py_json_dumps(other),
    }
}

/// Python: `cl.join_with_commas(*args)`.
pub fn join_with_commas(args: &[Value]) -> String {
    args.iter().map(py_str).collect::<Vec<_>>().join(", ")
}

/// Python: `cl.join_with_newlines(*args)`.
pub fn join_with_newlines(args: &[Value]) -> String {
    args.iter().map(py_str).collect::<Vec<_>>().join("\n")
}

/// Python: `cl.trim_and_collapse_spaces(s)`.
pub fn trim_and_collapse_spaces(s: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\s+").replace_all(py_strip(s), " ").into_owned()
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace())
}

/// Python: `cl.link_matches_path(link, path)`; `link` may be a string or a dict with `link`/`href`/`url`.
pub fn link_matches_path(link: &Value, path: &str) -> bool {
    let l = match link {
        Value::Object(m) => m
            .get("link")
            .or_else(|| m.get("href"))
            .or_else(|| m.get("url"))
            .cloned()
            .unwrap_or(Value::Null),
        other => other.clone(),
    };
    match l {
        Value::String(s) => extract_path_from_link(&s)
            .trim_matches('/')
            .starts_with(path.trim_matches('/')),
        _ => false,
    }
}

/// Python: `cl.filter_links_by_path(links, path)`.
pub fn filter_links_by_path(links: &[Value], path: &str) -> Option<Vec<Value>> {
    match links.first() {
        None => Some(vec![]),
        Some(Value::Object(_) | Value::String(_)) => Some(
            links
                .iter()
                .filter(|l| link_matches_path(l, path))
                .cloned()
                .collect(),
        ),
        Some(_) => None,
    }
}

/// Python: `cl.pluralize(word, items)`.
pub fn pluralize(word: &str, n_items: usize) -> String {
    if n_items <= 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

/// Python: `cl.flatten_list(list_of_lists)` — recursive.
pub fn flatten_list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.iter().flat_map(flatten_list).collect(),
        other => vec![other.clone()],
    }
}

/// Python: `cl.find_value_in_dict(obj, filter)`.
pub fn find_value_in_dict(
    obj: &Map<String, Value>,
    filter: impl Fn(&str, &Value) -> bool,
) -> Option<Value> {
    obj.iter()
        .find(|(k, v)| filter(k, v))
        .map(|(_, v)| v.clone())
}

/// Python: `cl.sort_object_by_keys(obj, *ordered_keys, reverse=False)`.
pub fn sort_object_by_keys(
    obj: &Map<String, Value>,
    ordered_keys: &[&str],
    reverse: bool,
) -> Map<String, Value> {
    let mut out = Map::new();
    if reverse {
        for (k, v) in obj {
            if !ordered_keys.contains(&k.as_str()) {
                out.insert(k.clone(), v.clone());
            }
        }
        for k in ordered_keys {
            if let Some(v) = obj.get(*k) {
                out.insert((*k).to_string(), v.clone());
            }
        }
    } else {
        for k in ordered_keys {
            if let Some(v) = obj.get(*k) {
                out.insert((*k).to_string(), v.clone());
            }
        }
        for (k, v) in obj {
            if !out.contains_key(k) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

/// Python: `cl.rename_keys(original_obj, renaming_map)`.
pub fn rename_keys(obj: &Map<String, Value>, renaming: &[(&str, &str)]) -> Map<String, Value> {
    obj.iter()
        .map(|(k, v)| {
            let nk = renaming
                .iter()
                .find(|(from, _)| from == k)
                .map_or(k.as_str(), |(_, to)| *to);
            (nk.to_string(), v.clone())
        })
        .collect()
}

/// Python: `cl.base64_decode(encoded_str)`.
pub fn base64_decode(encoded: &str) -> Result<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| Error::Value(format!("invalid base64: {e}")))?;
    String::from_utf8(bytes).map_err(|e| Error::Value(format!("decoded bytes are not UTF-8: {e}")))
}
