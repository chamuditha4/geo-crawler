//! File output helpers. Python: `botasaurus/bt.py` + `output.py`.
//!
//! Files go to `output/` unless the name contains `/` (or `\`).

use crate::{prompt::prompt, py_float_repr, py_json_dumps, py_json_dumps_indent, Error, Result};
use rust_xlsxwriter::Workbook;
use serde_json::{Map, Value};
use std::io::ErrorKind as IoKind;
use std::path::Path;
use std::sync::RwLock;

static OUTPUT_DIR: RwLock<Option<String>> = RwLock::new(None);

/// Python: `get_output_directory()` (default `"output/"`).
pub fn get_output_directory() -> String {
    OUTPUT_DIR
        .read()
        .unwrap()
        .clone()
        .unwrap_or_else(|| "output/".to_string())
}

/// Python: `set_output_directory(directory)`.
pub fn set_output_directory(directory: &str) {
    *OUTPUT_DIR.write().unwrap() = Some(directory.to_string());
}

/// Python: `get_output_path(filename)` (`os.path.join`).
pub fn get_output_path(filename: &str) -> String {
    let dir = get_output_directory();
    if dir.is_empty() || dir.ends_with('/') {
        format!("{dir}{filename}")
    } else {
        format!("{dir}/{filename}")
    }
}

fn is_slash_not_in_filename(f: &str) -> bool {
    !f.contains('/') && !f.contains('\\')
}

fn ensure_parent(path: &str) -> Result<()> {
    if let Some(p) = Path::new(path).parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p)?;
        }
    }
    Ok(())
}

/// Python: `append_output_if_needed(filename)`.
pub fn append_output_if_needed(filename: &str) -> String {
    let f = filename.trim();
    if is_slash_not_in_filename(f) {
        get_output_path(f)
    } else {
        f.to_string()
    }
}

fn fix_ext(filename: &str, ext: &str) -> String {
    let f = append_output_if_needed(filename);
    if f.ends_with(ext) {
        f
    } else {
        f + ext
    }
}
/// Python: `fix_json_filename`
pub fn fix_json_filename(f: &str) -> String {
    fix_ext(f, ".json")
}
/// Python: `fix_csv_filename`
pub fn fix_csv_filename(f: &str) -> String {
    fix_ext(f, ".csv")
}
/// Python: `fix_excel_filename`
pub fn fix_excel_filename(f: &str) -> String {
    fix_ext(f, ".xlsx")
}

/// Run `op`; on PermissionDenied prompt the user once and retry (Python recurses forever;
/// we give up when stdin is closed).
fn with_permission_retry<T>(
    path: &str,
    what: &str,
    mut op: impl FnMut() -> Result<T>,
) -> Result<T> {
    loop {
        match op() {
            Err(Error::Io(e)) if e.kind() == IoKind::PermissionDenied => {
                let msg = format!("{path} is currently open in another application{what}. Please close the the Application and press 'Enter' to save.");
                if prompt(&msg, true).is_none() {
                    return Err(Error::Io(e));
                }
            }
            r => return r,
        }
    }
}

/// Python: `utils.write_file(data, path)` (raw, no output-dir logic).
pub fn write_raw(data: &[u8], path: &str) -> Result<()> {
    ensure_parent(path)?;
    std::fs::write(path, data)?;
    Ok(())
}

/// Python: `bt.write_json(data, filename, log=True, indent=4)`. Returns the written path.
pub fn write_json(data: &Value, filename: &str, log: bool) -> Result<String> {
    write_json_indent(data, filename, log, 4)
}

/// Same as [`write_json`] with a custom indent.
pub fn write_json_indent(data: &Value, filename: &str, log: bool, indent: usize) -> Result<String> {
    let path = fix_json_filename(filename);
    let body = py_json_dumps_indent(data, indent);
    with_permission_retry(&path, "", || write_raw(body.as_bytes(), &path))?;
    if log {
        println!("View written JSON file at {path}");
    }
    Ok(path)
}

/// Python: `bt.read_json(filename)`
pub fn read_json(filename: &str) -> Result<Value> {
    let s = std::fs::read_to_string(fix_json_filename(filename))?;
    Ok(serde_json::from_str(&s)?)
}

/// Python: `bt.write_temp_json(data, log=True, indent=4)`
pub fn write_temp_json(data: &Value, log: bool) -> Result<String> {
    let path = write_json_indent(data, "temp", false, 4)?;
    if log {
        println!("View written JSON file at {path}");
    }
    Ok(path)
}
/// Python: `bt.read_temp_json()`
pub fn read_temp_json() -> Result<Value> {
    read_json("temp")
}

/// Python: `bt.file_exists(filename)`
pub fn file_exists(filename: &str) -> bool {
    Path::new(&append_output_if_needed(filename)).is_file()
}

// ---------- data normalisation (shared by csv/excel) ----------

fn normalize_data(data: &Value) -> Vec<Map<String, Value>> {
    match data {
        Value::Null => vec![],
        Value::Array(items) => items
            .iter()
            .filter(|i| !i.is_null())
            .map(|i| match i {
                Value::Object(m) => m.clone(),
                other => {
                    let mut m = Map::new();
                    m.insert("data".into(), other.clone());
                    m
                }
            })
            .collect(),
        Value::Object(m) => vec![m.clone()],
        other => {
            let mut m = Map::new();
            m.insert("data".into(), other.clone());
            vec![m]
        }
    }
}

/// Python: `get_fieldnames` (union of keys, first-seen order) and
/// `normalize_dicts_by_fieldnames`.
fn clean_data(data: &Value) -> Vec<Map<String, Value>> {
    let rows = normalize_data(data);
    let mut fields: Vec<&String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in &rows {
        for k in r.keys() {
            if seen.insert(k) {
                fields.push(k);
            }
        }
    }
    rows.iter()
        .map(|r| {
            fields
                .iter()
                .map(|k| ((*k).clone(), r.get(*k).cloned().unwrap_or(Value::Null)))
                .collect()
        })
        .collect()
}

fn cap(s: &str) -> String {
    if s.chars().count() > 32767 {
        let mut t: String = s.chars().take(32764).collect();
        t.push_str("...");
        t
    } else {
        s.to_string()
    }
}

fn nested_to_json(rows: Vec<Map<String, Value>>, excel: bool) -> Vec<Map<String, Value>> {
    rows.into_iter()
        .map(|r| {
            r.into_iter()
                .map(|(k, v)| {
                    let nv = match &v {
                        Value::Array(_) | Value::Object(_) => {
                            let s = py_json_dumps(&v);
                            Value::String(if excel { cap(&s) } else { s })
                        }
                        Value::String(s) if excel => Value::String(cap(s)),
                        _ => v,
                    };
                    (k, nv)
                })
                .collect()
        })
        .collect()
}

/// Python `str(value)` for scalar cells.
fn py_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                py_float_repr(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(s) => s.clone(),
        other => py_json_dumps(other),
    }
}

/// Python `csv.writer` with `QUOTE_MINIMAL` and `\r\n` terminator.
fn csv_line(fields: &[String], out: &mut String) {
    if fields.len() == 1 && fields[0].is_empty() {
        out.push_str("\"\"");
    } else {
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if f.contains([',', '"', '\r', '\n']) {
                out.push('"');
                out.push_str(&f.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(f);
            }
        }
    }
    out.push_str("\r\n");
}

/// `csv.DictWriter(fieldnames).writeheader(); writerows(convert_nested_to_json(rows))` as one string (botasaurus_server's
/// `make_csv`): missing keys are empty cells, nested values JSON strings, `\r\n` line ends.
pub fn csv_text(rows: &[Map<String, Value>], fieldnames: &[String]) -> String {
    let rows = nested_to_json(rows.to_vec(), false);
    let mut out = String::new();
    csv_line(fieldnames, &mut out);
    for r in &rows {
        let cells: Vec<String> = fieldnames
            .iter()
            .map(|f| r.get(f).map(py_str).unwrap_or_default())
            .collect();
        csv_line(&cells, &mut out);
    }
    out
}

/// The `.xlsx` bytes of `data` (list of dicts), like `bt.write_excel` but in memory.
pub fn excel_bytes(data: &Value, convert_strings_to_urls: bool) -> Result<Vec<u8>> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir()
        .join(format!(
            "gc-xlsx-{}-{}.xlsx",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
        .display()
        .to_string();
    let written = write_excel(data, &path, false, convert_strings_to_urls);
    let bytes = written.and_then(|_| Ok(std::fs::read(&path)?));
    let _ = std::fs::remove_file(&path);
    bytes
}

/// Python: `bt.write_csv(data, filename, log=True)`. Nested values become JSON strings.
pub fn write_csv(data: &Value, filename: &str, log: bool) -> Result<String> {
    let rows = nested_to_json(clean_data(data), false);
    let path = fix_csv_filename(filename);
    let fields: Vec<String> = rows
        .first()
        .map(|r| r.keys().cloned().collect())
        .unwrap_or_default();
    let mut body = String::new();
    csv_line(&fields, &mut body);
    for r in &rows {
        let cells: Vec<String> = r.values().map(py_str).collect();
        csv_line(&cells, &mut body);
    }
    with_permission_retry(&path, " (e.g., Excel)", || {
        write_raw(body.as_bytes(), &path)
    })?;
    if log {
        println!("View written CSV file at {path}");
    }
    Ok(path)
}

/// Python: `bt.read_csv(filename)` (`csv.DictReader`: all values are strings).
pub fn read_csv(filename: &str) -> Result<Value> {
    let path = fix_csv_filename(filename);
    let mut rdr = csv::ReaderBuilder::new().flexible(true).from_path(path)?;
    let headers = rdr.headers()?.clone();
    let mut out = Vec::new();
    for rec in rdr.records() {
        let rec = rec?;
        let mut m = Map::new();
        for (i, h) in headers.iter().enumerate() {
            m.insert(
                h.to_string(),
                rec.get(i)
                    .map_or(Value::Null, |s| Value::String(s.to_string())),
            );
        }
        out.push(Value::Object(m));
    }
    Ok(Value::Array(out))
}

/// Python: `bt.write_temp_csv`
pub fn write_temp_csv(data: &Value, log: bool) -> Result<String> {
    write_csv(data, "temp.csv", log)
}
/// Python: `bt.read_temp_csv`
pub fn read_temp_csv() -> Result<Value> {
    read_csv("temp.csv")
}

// ---------- excel ----------

const MAX_EXCEL_LINKS: usize = 65528;

/// xlsxwriter's `strings_to_urls` patterns: `[fh]tt?ps?://`, `mailto:`, `(in|ex)ternal:`.
fn looks_like_url(s: &str) -> bool {
    let b = s.as_bytes();
    if s.starts_with("mailto:") || s.starts_with("internal:") || s.starts_with("external:") {
        return true;
    }
    let mut i = 0;
    if !matches!(b.first(), Some(b'f' | b'h')) {
        return false;
    }
    i += 1;
    if b.get(i) != Some(&b't') {
        return false;
    }
    i += 1;
    if b.get(i) == Some(&b't') {
        i += 1;
    }
    if b.get(i) != Some(&b'p') {
        return false;
    }
    i += 1;
    if b.get(i) == Some(&b's') {
        i += 1;
    }
    s[i..].starts_with("://")
}

fn xl<T>(r: std::result::Result<T, rust_xlsxwriter::XlsxError>) -> Result<T> {
    r.map_err(|e| Error::Excel(e.to_string()))
}

/// Python: `write_workbook` (xlsxwriter semantics: URL strings -> hyperlinks, `=...` -> formula,
/// empty string / None -> blank).
fn write_workbook(
    rows: &[Map<String, Value>],
    filename: &str,
    strings_to_urls: bool,
) -> Result<()> {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    if let Some(first) = rows.first() {
        for (c, name) in first.keys().enumerate() {
            xl(ws.write_string(0, c as u16, name))?;
        }
    }
    let url_count: usize = if strings_to_urls {
        rows.iter()
            .flat_map(|r| r.values())
            .filter(|v| matches!(v, Value::String(s) if looks_like_url(s) && s.len() <= 2079))
            .count()
    } else {
        0
    };
    // Python restarts without URL conversion once the hyperlink limit is exceeded.
    let urls_on = strings_to_urls && url_count <= MAX_EXCEL_LINKS;
    for (ri, r) in rows.iter().enumerate() {
        let row = (ri + 1) as u32;
        for (c, v) in r.values().enumerate() {
            let c = c as u16;
            match v {
                Value::Null => {}
                Value::Bool(b) => {
                    xl(ws.write_boolean(row, c, *b))?;
                }
                Value::Number(n) => {
                    xl(ws.write_number(row, c, n.as_f64().unwrap_or(f64::NAN)))?;
                }
                Value::String(s) if s.is_empty() => {}
                Value::String(s) if s.starts_with('=') => {
                    xl(ws.write_formula(row, c, s.as_str()))?;
                }
                Value::String(s) if urls_on && looks_like_url(s) && s.len() <= 2079 => {
                    xl(ws.write_url(row, c, s.as_str()))?;
                }
                Value::String(s) => {
                    xl(ws.write_string(row, c, s))?;
                }
                other => {
                    xl(ws.write_string(row, c, py_json_dumps(other)))?;
                }
            }
        }
    }
    ensure_parent(filename)?;
    xl(wb.save(filename))
}

/// Python: `bt.write_excel(data, filename, log=True, convert_strings_to_urls=True)`.
pub fn write_excel(
    data: &Value,
    filename: &str,
    log: bool,
    convert_strings_to_urls: bool,
) -> Result<String> {
    let rows = nested_to_json(clean_data(data), true);
    let path = fix_excel_filename(filename);
    with_permission_retry(&path, " (e.g., Excel)", || {
        write_workbook(&rows, &path, convert_strings_to_urls)
    })?;
    if log {
        println!("View written Excel file at {path}");
    }
    Ok(path)
}

/// Python: `bt.read_excel(filename)` -> list of dicts keyed by the first row.
pub fn read_excel(filename: &str) -> Result<Value> {
    use calamine::{open_workbook_auto, Data, Reader};
    let path = fix_excel_filename(filename);
    let mut wb = open_workbook_auto(&path).map_err(|e| Error::Excel(e.to_string()))?;
    let range = wb
        .worksheet_range_at(0)
        .ok_or_else(|| Error::Excel("workbook has no sheets".into()))?
        .map_err(|e| Error::Excel(e.to_string()))?;
    let mut rows = range.rows();
    let headers: Vec<String> = match rows.next() {
        Some(h) => h.iter().map(|c| c.to_string()).collect(),
        None => return Ok(Value::Array(vec![])),
    };
    let conv = |c: &Data| -> Value {
        match c {
            Data::Empty => Value::Null,
            Data::String(s) => Value::String(s.clone()),
            Data::Bool(b) => Value::Bool(*b),
            Data::Int(i) => Value::from(*i),
            Data::Float(f) => {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    Value::from(*f as i64)
                } else {
                    Value::from(*f)
                }
            }
            other => Value::String(other.to_string()),
        }
    };
    let out = rows
        .map(|r| {
            Value::Object(
                headers
                    .iter()
                    .enumerate()
                    .map(|(i, h)| (h.clone(), r.get(i).map_or(Value::Null, conv)))
                    .collect(),
            )
        })
        .collect();
    Ok(Value::Array(out))
}

/// Python: `bt.write_temp_excel`
pub fn write_temp_excel(data: &Value, log: bool, convert_strings_to_urls: bool) -> Result<String> {
    write_excel(data, "temp.xlsx", log, convert_strings_to_urls)
}
/// Python: `bt.read_temp_excel`
pub fn read_temp_excel() -> Result<Value> {
    read_excel("temp.xlsx")
}

// ---------- html / plain files ----------

/// Python: `bt.write_html(data, filename, log=True)`
pub fn write_html(data: &str, filename: &str, log: bool) -> Result<String> {
    let path = fix_ext(filename, ".html");
    write_raw(data.as_bytes(), &path)?;
    if log {
        println!("View written HTML file at {path}");
    }
    Ok(path)
}
/// Python: `bt.read_html(filename)`
pub fn read_html(filename: &str) -> Result<String> {
    Ok(std::fs::read_to_string(fix_ext(filename, ".html"))?)
}
/// Python: `bt.write_temp_html`
pub fn write_temp_html(data: &str, log: bool) -> Result<String> {
    write_html(data, "temp.html", log)
}
/// Python: `bt.read_temp_html`
pub fn read_temp_html() -> Result<String> {
    read_html("temp.html")
}
/// Python: `bt.write_file(data, filename, log=True)`
pub fn write_file(data: &str, filename: &str, log: bool) -> Result<String> {
    let path = append_output_if_needed(filename);
    write_raw(data.as_bytes(), &path)?;
    if log {
        println!("View written file at {path}");
    }
    Ok(path)
}
/// Python: `bt.read_file(filename)`
pub fn read_file(filename: &str) -> Result<String> {
    Ok(std::fs::read_to_string(append_output_if_needed(filename))?)
}
/// Python: `bt.write_temp_file`
pub fn write_temp_file(data: &str, log: bool) -> Result<String> {
    write_file(data, "temp.txt", log)
}
/// Python: `bt.read_temp_file`
pub fn read_temp_file() -> Result<String> {
    read_file("temp.txt")
}

// ---------- zip ----------

fn zip_err(e: zip::result::ZipError) -> Error {
    Error::Runtime(format!("zip error: {e}"))
}

fn zip_dir(
    root: &Path,
    zw: &mut zip::ZipWriter<std::fs::File>,
    opts: zip::write::SimpleFileOptions,
) -> Result<()> {
    // Python `zipdir`: archive names are relative to the parent of `root` (so the folder name is kept).
    let parent = root.parent().unwrap_or(Path::new(""));
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let name = p
                    .strip_prefix(parent)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                zw.start_file(name, opts).map_err(zip_err)?;
                std::io::copy(&mut std::fs::File::open(&p)?, zw)?;
            }
        }
    }
    Ok(())
}

/// Python: `bt.zip_files(filenames, output_filename=None, log=True)`.
/// Returns `Ok(None)` where Python prints an error and returns `None`.
pub fn zip_files(
    filenames: &[&str],
    output_filename: Option<&str>,
    log: bool,
) -> Result<Option<String>> {
    let files: Vec<&str> = filenames
        .iter()
        .copied()
        .filter(|f| !f.is_empty())
        .collect();
    if files.is_empty() {
        println!("No files to zip.");
        return Ok(None);
    }
    let mut out = match output_filename {
        Some(o) if !o.is_empty() => o.to_string(),
        _ if files.len() == 1 => format!(
            "./{}.zip",
            Path::new(files[0])
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ),
        _ => "./data.zip".to_string(),
    };
    if !out.ends_with(".zip") {
        out.push_str(".zip");
    }
    if is_slash_not_in_filename(&out) {
        out = format!("./{}", out.trim());
    } else {
        ensure_parent(&out)?;
    }
    let attempt = || -> Result<()> {
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&out)?);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for f in &files {
            let p = Path::new(f);
            if !p.exists() {
                return Err(Error::Runtime(format!(
                    "{f}' not found. Unable to add to zip archive."
                )));
            }
            if p.is_dir() {
                zip_dir(p, &mut zw, opts)?;
            } else {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                zw.start_file(name, opts).map_err(zip_err)?;
                std::io::copy(&mut std::fs::File::open(p)?, &mut zw)?;
            }
        }
        zw.finish().map_err(zip_err)?;
        Ok(())
    };
    match with_permission_retry(&out, "", attempt) {
        Ok(()) => {
            if log {
                println!("View written ZIP file at {out}");
            }
            Ok(Some(out))
        }
        Err(Error::Runtime(m)) | Err(Error::Custom(m)) => {
            println!("Error while zipping files: {m}");
            Ok(None)
        }
        Err(e) => {
            println!("Error while zipping files: {e}");
            Ok(None)
        }
    }
}

fn dir_has_no_items(p: &Path) -> bool {
    std::fs::read_dir(p)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true)
}

/// Python: `bt.unzip_file(filename, output_folder_path=None, force=False, log=True)`.
/// Returns `Ok(None)` where Python prints a message and returns `None`.
pub fn unzip_file(
    filename: &str,
    output_folder_path: Option<&str>,
    force: bool,
    log: bool,
) -> Result<Option<String>> {
    if filename.is_empty() {
        println!("No file provided to unzip.");
        return Ok(None);
    }
    let fp = Path::new(filename);
    if !fp.exists() {
        println!("File '{filename}' not found.");
        return Ok(None);
    }
    if !filename.ends_with(".zip") {
        println!("File '{filename}' is not a zip file.");
        return Ok(None);
    }
    let mut archive = match std::fs::File::open(fp)
        .map_err(Error::from)
        .and_then(|f| zip::ZipArchive::new(f).map_err(zip_err))
    {
        Ok(a) => a,
        Err(_) => {
            println!("Error: '{filename}' is not a valid zip file.");
            return Ok(None);
        }
    };
    let base_name = fp
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cwd = std::env::current_dir()?;
    let out_dir = match output_folder_path {
        None => cwd.join(&base_name),
        Some(p) => Path::new(p.trim_end_matches('/')).to_path_buf(),
    };
    if out_dir.exists() && !dir_has_no_items(&out_dir) && !force {
        println!("Error: Folder '{}' already exists.", out_dir.display());
        return Ok(None);
    }
    std::fs::create_dir_all(&out_dir)?;
    // `extract` rejects path traversal (zip-slip) entries.
    archive.extract(&out_dir).map_err(zip_err)?;

    let out_name = out_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let nested = out_dir.join(&out_name);
    if nested.is_dir() && std::fs::read_dir(&out_dir)?.count() <= 1 {
        // Python: a zip holding a single folder of the same name is flattened.
        let tmp = fp
            .parent()
            .unwrap_or(Path::new(""))
            .join(format!("__{base_name}"));
        std::fs::rename(&nested, &tmp)?;
        std::fs::remove_dir_all(&out_dir)?;
        std::fs::rename(&tmp, &base_name)?;
    }
    let shown = out_dir.display().to_string();
    if log {
        if out_dir == cwd.join(&out_name) {
            println!("Unzipped files can be found in the folder: ./{out_name}");
        } else {
            println!("Unzipped files can be found in the folder: {shown}");
        }
    }
    Ok(Some(shown))
}
