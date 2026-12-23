//! A scraper registered with the server. Python: `Server.add_scraper(...)` and the `_Server` registry.

use crate::casefy::titlecase;
use crate::filters::Filter;
use crate::sorts::Sort;
use crate::views::View;
use futures_util::future::BoxFuture;
use gc_core::{Browser, CacheMode, Requests, Task, TaskOutput};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScraperType {
    Browser,
    Request,
    Task,
}

impl ScraperType {
    pub fn as_str(self) -> &'static str {
        match self {
            ScraperType::Browser => "browser",
            ScraperType::Request => "request",
            ScraperType::Task => "task",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "browser" => Some(ScraperType::Browser),
            "request" => Some(ScraperType::Request),
            "task" => Some(ScraperType::Task),
            _ => None,
        }
    }
}

/// Runs one task: `(data, metadata)` → the scraper's output, or the error text (the failure log stored as the task result).
pub type RunFn =
    Arc<dyn Fn(Value, Value) -> BoxFuture<'static, Result<TaskOutput, String>> + Send + Sync>;
pub type SplitFn = Arc<dyn Fn(&Value) -> Vec<Value> + Send + Sync>;
pub type TaskNameFn = Arc<dyn Fn(&Value) -> String + Send + Sync>;

/// Builder for [`Server::add_scraper`](crate::Server::add_scraper).
#[derive(Clone)]
pub struct ScraperSpec {
    pub(crate) name: String,
    pub(crate) scraper_type: ScraperType,
    pub(crate) run: RunFn,
    pub(crate) display_name: Option<String>,
    pub(crate) input_js: Option<String>,
    pub(crate) get_task_name: Option<TaskNameFn>,
    pub(crate) create_all_task: bool,
    pub(crate) split_task: Option<SplitFn>,
    pub(crate) filters: Vec<Filter>,
    pub(crate) sorts: Vec<Sort>,
    pub(crate) views: Vec<View>,
    pub(crate) remove_duplicates_by: Option<String>,
}

impl ScraperSpec {
    /// Any async function as the scraper. `name` is the Python function's `__name__` (also the input file name).
    pub fn new(
        name: &str,
        scraper_type: ScraperType,
        run: impl Fn(Value, Value) -> BoxFuture<'static, Result<TaskOutput, String>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        ScraperSpec {
            name: name.to_string(),
            scraper_type,
            run: Arc::new(run),
            display_name: None,
            input_js: None,
            get_task_name: None,
            create_all_task: false,
            split_task: None,
            filters: vec![],
            sorts: vec![],
            views: vec![],
            remove_duplicates_by: None,
        }
    }

    /// An `@task` scraper (its own retry/exception options apply; output files, cache and parallelism are off, as the server
    /// calls Python's with `output=None, cache=False, raise_exception=True, parallel=None, ...`).
    pub fn from_task(name: &str, task: Task) -> Self {
        let base = task.options().clone();
        Self::new(name, ScraperType::Task, move |data, meta| {
            let t = task.clone();
            let mut o = base
                .clone()
                .no_output()
                .cache(CacheMode::Off)
                .beep(false)
                .close_on_crash(true)
                .raise_exception(true)
                .create_error_logs(false);
            o = o.metadata(meta);
            Box::pin(async move {
                t.run_with(data, o)
                    .await
                    .map(|value| TaskOutput {
                        value,
                        dont_cache: false,
                    })
                    .map_err(|e| e.to_string())
            })
        })
    }

    /// An `@request` scraper.
    pub fn from_requests(name: &str, scraper: Requests) -> Self {
        let base = scraper.options().clone();
        Self::new(name, ScraperType::Request, move |data, meta| {
            let s = scraper.clone();
            let mut o = base
                .clone()
                .no_output()
                .cache(CacheMode::Off)
                .beep(false)
                .close_on_crash(true)
                .raise_exception(true)
                .create_error_logs(false);
            o = o.metadata(meta);
            Box::pin(async move {
                s.run_with(data, o)
                    .await
                    .map(|value| TaskOutput {
                        value,
                        dont_cache: false,
                    })
                    .map_err(|e| e.to_string())
            })
        })
    }

    /// A `@browser` scraper.
    pub fn from_browser(name: &str, scraper: Browser) -> Self {
        let base = scraper.options().clone();
        Self::new(name, ScraperType::Browser, move |data, meta| {
            let s = scraper.clone();
            let mut o = base
                .clone()
                .no_output()
                .cache(CacheMode::Off)
                .beep(false)
                .close_on_crash(true)
                .raise_exception(true)
                .create_error_logs(false);
            o = o.metadata(meta);
            Box::pin(async move {
                s.run_with(data, o)
                    .await
                    .map(|value| TaskOutput {
                        value,
                        dont_cache: false,
                    })
                    .map_err(|e| e.to_string())
            })
        })
    }

    pub fn display_name(mut self, n: &str) -> Self {
        self.display_name = Some(n.to_string());
        self
    }
    /// The JavaScript that defines the scraper's input form (what Python reads from `backend/inputs/<name>.js`).
    pub fn input_js(mut self, js: impl Into<String>) -> Self {
        self.input_js = Some(js.into());
        self
    }
    pub fn get_task_name(mut self, f: impl Fn(&Value) -> String + Send + Sync + 'static) -> Self {
        self.get_task_name = Some(Arc::new(f));
        self
    }
    /// `create_all_task=True` needs `split_task`.
    pub fn create_all_task(mut self, yes: bool) -> Self {
        self.create_all_task = yes;
        self
    }
    pub fn split_task(mut self, f: impl Fn(&Value) -> Vec<Value> + Send + Sync + 'static) -> Self {
        self.split_task = Some(Arc::new(f));
        self
    }
    pub fn filters(mut self, f: Vec<Filter>) -> Self {
        self.filters = f;
        self
    }
    pub fn sorts(mut self, s: Vec<Sort>) -> Self {
        self.sorts = s;
        self
    }
    pub fn views(mut self, v: Vec<View>) -> Self {
        self.views = v;
        self
    }
    pub fn remove_duplicates_by(mut self, key: &str) -> Self {
        self.remove_duplicates_by = Some(key.to_string());
        self
    }
}

/// A registered scraper (validated; `no_sort` inserted).
pub struct ScraperDef {
    pub scraper_name: String,
    pub display_name: String,
    pub input_js: String,
    pub scraper_type: ScraperType,
    pub run: RunFn,
    pub get_task_name: Option<TaskNameFn>,
    pub create_all_task: bool,
    pub split_task: Option<SplitFn>,
    pub filters: Vec<Filter>,
    pub sorts: Vec<Sort>,
    pub views: Vec<View>,
    pub default_sort: String,
    pub remove_duplicates_by: Option<String>,
}

fn duplicates(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|i| !seen.insert((*i).clone()))
        .cloned()
        .collect()
}

impl ScraperDef {
    /// Python: the validation in `Server.add_scraper`.
    pub fn from_spec(spec: ScraperSpec) -> Result<ScraperDef, String> {
        if spec.create_all_task && spec.split_task.is_none() {
            return Err(
                "split_task function must be provided when create_all_task is True.".into(),
            );
        }
        let dup_views = duplicates(spec.views.iter().map(|v| v.id.clone()).collect());
        if !dup_views.is_empty() {
            return Err(format!("Duplicate views found: {dup_views:?}"));
        }
        let dup_sorts = duplicates(spec.sorts.iter().map(|s| s.id.clone()).collect());
        if !dup_sorts.is_empty() {
            return Err(format!("Duplicate sorts found: {dup_sorts:?}"));
        }
        let mut default_sort: Option<String> = None;
        for s in &spec.sorts {
            if s.id == "no_sort" {
                return Err("Sort id 'no_sort' is reserved. Kindly use a different id.".into());
            }
            if s.is_default {
                if let Some(prev) = &default_sort {
                    return Err(format!("More than one default sort ({prev}, {}) found. Kindly apply is_default sort on 1 Sort.", s.id));
                }
                default_sort = Some(s.id.clone());
            }
        }
        let default_sort = default_sort.unwrap_or_else(|| "no_sort".to_string());
        let mut nosort = Sort::composite("No Sort", vec![]);
        nosort.id = "no_sort".into();
        nosort.is_default = default_sort == "no_sort";
        let mut sorts = vec![nosort];
        sorts.extend(spec.sorts);
        let dup_filters = duplicates(spec.filters.iter().map(|f| f.id.clone()).collect());
        if !dup_filters.is_empty() {
            return Err(format!("Duplicate filters found: {dup_filters:?}"));
        }
        let input_js = match spec.input_js {
            Some(js) => js,
            None => {
                let path = format!("backend/inputs/{}.js", spec.name);
                std::fs::read_to_string(&path).map_err(|_| {
                    format!(
                        "Input js file not found for {}, at path {path}. Kindly create it.",
                        spec.name
                    )
                })?
            }
        };
        Ok(ScraperDef {
            display_name: spec.display_name.unwrap_or_else(|| titlecase(&spec.name)),
            scraper_name: spec.name,
            input_js: replace_require(&input_js),
            scraper_type: spec.scraper_type,
            run: spec.run,
            get_task_name: spec.get_task_name,
            create_all_task: spec.create_all_task,
            split_task: spec.split_task,
            filters: spec.filters,
            sorts,
            views: spec.views,
            default_sort,
            remove_duplicates_by: spec.remove_duplicates_by,
        })
    }

    /// Python: one entry of `get_scrapers_config()`.
    pub fn config_json(&self) -> Value {
        use sha2::{Digest, Sha256};
        let hash: String = Sha256::digest(self.input_js.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        json!({
            "name": self.display_name,
            "scraper_name": self.scraper_name,
            "input_js": self.input_js,
            "input_js_hash": hash,
            "filters": self.filters.iter().map(Filter::to_json).collect::<Vec<_>>(),
            "sorts": self.sorts.iter().map(Sort::to_json).collect::<Vec<_>>(),
            "views": self.views.iter().map(View::to_json).collect::<Vec<_>>(),
            "default_sort": self.default_sort,
        })
    }
}

/// Python: `replace_require_with_json` — `require('botasaurus-controls')` becomes the `FileTypes` object, as the UI evaluates
/// the input js itself.
pub fn replace_require(code: &str) -> String {
    let replacement = gc_utils::py_json_dumps(&json!({"FileTypes": {
        "IMAGE": ["jpeg", "jpg", "png", "gif", "bmp", "svg", "webp"],
        "EXCEL": ["xls", "xlsx"],
        "AUDIO": ["mp3", "wav", "ogg", "m4a", "flac"],
        "CSV": ["csv"],
        "PDF": ["pdf"],
        "ZIP": ["zip"],
        "VIDEO": ["mp4", "avi", "mov", "wmv", "flv", "mkv"],
    }}));
    let re = regex::Regex::new(r#"require\s*\(\s*['"`]botasaurus-controls['"`]\s*\)\s*;?"#)
        .expect("valid regex");
    re.replace_all(code, regex::NoExpand(&replacement))
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_is_replaced_like_python() {
        let out =
            replace_require("const { FileTypes } = require( 'botasaurus-controls' );\nlet x = 1;");
        assert!(
            out.starts_with("const { FileTypes } = {\"FileTypes\": {\"IMAGE\": [\"jpeg\""),
            "{out}"
        );
        assert!(
            out.ends_with("}};\nlet x = 1;") || out.contains("}}\nlet x"),
            "{out}"
        );
        assert_eq!(replace_require("no require here"), "no require here");
    }
}
