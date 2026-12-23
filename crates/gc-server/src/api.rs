//! The REST API, route for route as in `task_routes.py` / `routes_db_logic.py` / `validation.py`.

use crate::casefy::kebabcase;
use crate::db::{isoformat, now_string, status, NewTask, Set};
use crate::error::{add_cors, json_response, ApiError, ApiResult};
use crate::executor;
use crate::filters::{apply_filters, truthy};
use crate::model::*;
use crate::scraper::ScraperDef;
use crate::server::{scraper_error_message, Shared};
use crate::sorts::apply_sorts;
use crate::views::apply_view_for_ui;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// The axum router; every request goes through [`dispatch`] so paths, methods and errors behave like bottle's.
pub fn router(shared: Arc<Shared>) -> Router {
    Router::new().fallback(handle).with_state(shared)
}

fn ok_message() -> Value {
    json!({"message": "OK"})
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: Option<&str>) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for pair in q.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        m.entry(percent_decode(k))
            .or_insert_with(|| percent_decode(v));
    }
    m
}

async fn handle(
    State(sh): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if method == Method::OPTIONS && uri.path().len() > 1 {
        let mut r = StatusCode::OK.into_response();
        r.headers_mut().insert(
            "Content-Type",
            HeaderValue::from_static("text/html; charset=UTF-8"),
        );
        add_cors(r.headers_mut(), false);
        return r;
    }
    let json_body = {
        let ct = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if ct.starts_with("application/json") {
            match serde_json::from_slice::<Value>(&body) {
                Ok(v) => Ok(Some(v)),
                Err(_) => Err(()),
            }
        } else {
            Ok(None)
        }
    };
    let query = parse_query(uri.query());
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost")
        .to_string();
    match dispatch(&sh, &method, uri.path(), &query, json_body, &host).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

fn int_segment(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return None;
    }
    s.parse().ok()
}

fn not_found() -> ApiError {
    ApiError {
        status: 404,
        body: json!({"message": "Not found"}),
    }
}

fn method_not_allowed() -> ApiError {
    ApiError {
        status: 405,
        body: json!({"message": "Method not allowed."}),
    }
}

async fn dispatch(
    sh: &Arc<Shared>,
    method: &Method,
    path: &str,
    q: &HashMap<String, String>,
    body: Result<Option<Value>, ()>,
    host: &str,
) -> ApiResult<Response> {
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let m = method.as_str();
    let is_json = |v: Value| Ok(json_response(200, &v));
    if path == "/" {
        return if m == "GET" {
            let mut r = StatusCode::SEE_OTHER.into_response();
            r.headers_mut().insert(
                "Location",
                HeaderValue::from_str(&format!("http://{host}/api")).map_err(ApiError::internal)?,
            );
            add_cors(r.headers_mut(), false);
            Ok(r)
        } else {
            Err(method_not_allowed())
        };
    }
    let body =
        || -> ApiResult<Option<Value>> { body.clone().map_err(|_| ApiError::msg("Invalid JSON")) };
    match seg.as_slice() {
        ["api"] if m == "GET" => is_json(ok_message()),
        ["api", "tasks", "create-task-async"] if m == "POST" => {
            is_json(create_async(sh, body()?).await?)
        }
        ["api", "tasks", "create-task-sync"] if m == "POST" => {
            is_json(create_sync(sh, body()?).await?)
        }
        ["api", "tasks"] if m == "GET" => is_json(get_tasks(sh, q)?),
        ["api", "tasks", "bulk-abort"] if m == "POST" => {
            for id in validate_patch_task(body()?)? {
                patch_task(sh, "abort", id)?;
            }
            is_json(ok_message())
        }
        ["api", "tasks", "bulk-delete"] if m == "POST" => {
            for id in validate_patch_task(body()?)? {
                patch_task(sh, "delete", id)?;
            }
            is_json(ok_message())
        }
        ["api", "tasks", id] if int_segment(id).is_some() => {
            let id = int_segment(id).unwrap_or(0);
            match m {
                "GET" => is_json(serialize_task(
                    &sh.db.get(id)?.ok_or_else(|| ApiError::task_not_found(id))?,
                    true,
                    &sh.results,
                )),
                "DELETE" => {
                    patch_task(sh, "delete", id)?;
                    is_json(ok_message())
                }
                _ => Err(method_not_allowed()),
            }
        }
        ["api", "tasks", id, "results"] if m == "POST" && int_segment(id).is_some() => {
            is_json(get_task_results(sh, int_segment(id).unwrap_or(0), body()?)?)
        }
        ["api", "tasks", id, "download"] if m == "POST" && int_segment(id).is_some() => {
            download(sh, int_segment(id).unwrap_or(0), body()?)
        }
        ["api", "tasks", id, "abort"] if m == "PATCH" && int_segment(id).is_some() => {
            patch_task(sh, "abort", int_segment(id).unwrap_or(0))?;
            is_json(ok_message())
        }
        ["api", "ui", "config"] if m == "GET" => {
            let mut c = sh.config.as_object().cloned().unwrap_or_default();
            c.insert(
                "scrapers".into(),
                Value::Array(sh.scrapers.iter().map(ScraperDef::config_json).collect()),
            );
            is_json(Value::Object(c))
        }
        ["api", "ui", "tasks", "is-any-task-updated"] if m == "POST" => {
            is_json(is_any_task_finished(sh, body()?)?)
        }
        ["api", "ui", "tasks", "is-task-updated"] if m == "POST" => {
            is_json(is_task_updated(sh, body()?)?)
        }
        ["api", "ui", "tasks"] if m == "GET" => {
            let page = q.get("page").map(String::as_str);
            if let Some(p) = page {
                if !valid_positive(p) {
                    return Err(ApiError::msg(
                        "Invalid 'page' parameter. It must be a positive integer.",
                    ));
                }
            }
            is_json(query_tasks(
                sh,
                true,
                page.and_then(|p| p.trim().parse().ok()).unwrap_or(1),
                Some(100),
                false,
            )?)
        }
        ["api", "ui", "tasks"] if m == "PATCH" => {
            let page = q.get("page").map(String::as_str);
            if !page.is_some_and(valid_positive) {
                return Err(ApiError::msg(
                    "Invalid 'page' parameter. Must be a positive integer.",
                ));
            }
            let (action, ids) = validate_ui_patch_task(body()?)?;
            for id in ids {
                patch_task(sh, &action, id)?;
            }
            is_json(query_tasks(
                sh,
                true,
                page.and_then(|p| p.trim().parse().ok()).unwrap_or(1),
                Some(100),
                false,
            )?)
        }
        ["api", "ui", "tasks", id, "results"] if m == "POST" && int_segment(id).is_some() => {
            is_json(get_ui_task_results(
                sh,
                int_segment(id).unwrap_or(0),
                body()?,
                q,
            )?)
        }
        _ => {
            let known = seg.first() == Some(&"api");
            if known && !matches!(m, "GET" | "POST" | "PATCH" | "DELETE") {
                Err(method_not_allowed())
            } else {
                Err(not_found())
            }
        }
    }
}

// ----------------------------------------------------------------------------------------------------- validation

fn valid_positive(s: &str) -> bool {
    s.trim().parse::<i64>().is_ok_and(|n| n > 0)
}

fn ensure_dict(b: &Option<Value>) -> ApiResult<&Map<String, Value>> {
    match b {
        None | Some(Value::Null) => Err(ApiError::msg("json body must be provided")),
        Some(Value::Object(m)) => Ok(m),
        Some(_) => Err(ApiError::msg("json body must be provided as an object")),
    }
}

fn is_list_of_ints(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Array(a)) if a.iter().all(|i| i.is_i64() || i.is_u64()))
}

fn validate_patch_task(b: Option<Value>) -> ApiResult<Vec<i64>> {
    let m = ensure_dict(&b)?;
    let ids = m.get("task_ids");
    if !ids.is_some_and(truthy) {
        return Err(ApiError::msg("'task_ids' must be provided"));
    }
    if !is_list_of_ints(ids) {
        return Err(ApiError::msg("'task_ids' must be a list of integers"));
    }
    Ok(ids
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default())
}

fn validate_ui_patch_task(b: Option<Value>) -> ApiResult<(String, Vec<i64>)> {
    let m = ensure_dict(&b)?;
    let action = m.get("action");
    if !action.is_some_and(truthy) {
        return Err(ApiError::msg("'action' must be provided"));
    }
    let Some(Value::String(a)) = action else {
        return Err(ApiError::msg("'action' must be a string"));
    };
    let a = a.to_lowercase();
    if a != "abort" && a != "delete" {
        return Err(ApiError::msg(
            "'action' must be either \"abort\" or \"delete\"",
        ));
    }
    let ids = m.get("task_ids");
    if !ids.is_some_and(truthy) {
        return Err(ApiError::msg("'task_ids' must be provided"));
    }
    if !is_list_of_ints(ids) {
        return Err(ApiError::msg("'task_ids' must be a list of integers"));
    }
    Ok((
        a,
        ids.and_then(Value::as_array)
            .map(|x| x.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default(),
    ))
}

fn dict_to_string(errors: &Map<String, Value>) -> String {
    errors
        .iter()
        .map(|(k, v)| {
            let vals: Vec<String> = v
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|x| {
                            x.as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| x.to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();
            format!("{k}: {}", vals.join("; "))
        })
        .collect::<Vec<_>>()
        .join(", \n")
}

fn name_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Python: `validate_scraper_name`.
fn validate_scraper_name(sh: &Shared, name: Option<&Value>) -> ApiResult<String> {
    let names = sh.names();
    let name = name.filter(|v| !v.is_null());
    if names.is_empty() {
        return Err(ApiError::msg(scraper_error_message(
            &names,
            &name.map(name_text).unwrap_or_else(|| "None".into()),
        )));
    }
    match name {
        None if names.len() == 1 => Ok(names[0].clone()),
        None => Err(ApiError::msg(format!("'scraper_name' must be provided when there are multiple scrapers. The scraper_name must be one of {}.", names.join(", ")))),
        Some(n) => {
            let n = name_text(n);
            if sh.scraper(&n).is_none() {
                return Err(ApiError::msg(scraper_error_message(&names, &n)));
            }
            Ok(n)
        }
    }
}

/// Python: `validate_task_request` → `(scraper_name, data, metadata)`.
async fn validate_task_request(
    sh: &Arc<Shared>,
    body: Option<Value>,
) -> ApiResult<(String, Value, Value)> {
    let m = ensure_dict(&body)?;
    let name = validate_scraper_name(sh, m.get("scraper_name"))?;
    let data = match m.get("data") {
        None | Some(Value::Null) => return Err(ApiError::msg("'data' key must be provided")),
        Some(d @ Value::Object(_)) => d.clone(),
        Some(_) => return Err(ApiError::msg("'data' key must be a valid JSON object")),
    };
    let input_js = sh
        .scraper(&name)
        .map(|s| s.input_js.clone())
        .unwrap_or_default();
    let (sh2, name2) = (sh.clone(), name.clone());
    let v = tokio::task::spawn_blocking(move || sh2.controls.validate(&name2, &input_js, &data))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    if !v.errors.is_empty() {
        return Err(ApiError::msg(dict_to_string(&v.errors)));
    }
    Ok((name, v.data, v.metadata))
}

struct ResultsRequest {
    filters: Option<Value>,
    sort: Option<String>,
    view: Option<String>,
    page: i64,
    per_page: Option<i64>,
}

fn validate_filters(m: &Map<String, Value>) -> ApiResult<Option<Value>> {
    match m.get("filters") {
        Some(f) if truthy(f) => {
            if !f.is_object() {
                return Err(ApiError::msg("Filters must be a dictionary"));
            }
            Ok(Some(f.clone()))
        }
        Some(f) => Ok(Some(f.clone())),
        None => Ok(None),
    }
}

fn validate_view(m: &Map<String, Value>, allowed: &[String]) -> ApiResult<Option<String>> {
    match m.get("view") {
        Some(v) if truthy(v) => {
            let Some(s) = v.as_str() else {
                return Err(ApiError::msg(
                    "View must be a string with at least one character",
                ));
            };
            let s = s.to_lowercase();
            if !allowed.contains(&s) {
                return Err(ApiError::msg(format!(
                    "Invalid view. Must be one of: {}.",
                    allowed.join(", ")
                )));
            }
            Ok(Some(s))
        }
        _ => Ok(None),
    }
}

fn validate_sort(
    m: &Map<String, Value>,
    allowed: &[String],
    default: &str,
) -> ApiResult<Option<String>> {
    let sort = m
        .get("sort")
        .cloned()
        .unwrap_or_else(|| Value::String(default.to_string()));
    if sort == json!("no_sort") {
        return Ok(None);
    }
    if truthy(&sort) {
        let Some(s) = sort.as_str() else {
            return Err(ApiError::msg(
                "Sort must be a string with at least one character",
            ));
        };
        let s = s.to_lowercase();
        if !allowed.contains(&s) {
            return Err(ApiError::msg(format!(
                "Invalid sort. Must be one of: {}.",
                allowed.join(", ")
            )));
        }
        return Ok(Some(s));
    }
    Ok(Some(default.to_string()))
}

fn int_param(v: &Value, what: &str) -> ApiResult<i64> {
    match v {
        Value::Number(n) if n.is_i64() => Ok(n.as_i64().unwrap_or(0)),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0) as i64),
        Value::String(s) => s
            .trim()
            .parse()
            .map_err(|_| ApiError::msg(format!("{what} must be an integer"))),
        Value::Bool(b) => Ok(*b as i64),
        _ => Err(ApiError::msg(format!("{what} must be an integer"))),
    }
}

fn validate_results_request(b: &Option<Value>, sc: &ScraperDef) -> ApiResult<ResultsRequest> {
    let m = ensure_dict(b)?;
    let filters = validate_filters(m)?;
    let sorts: Vec<String> = sc.sorts.iter().map(|s| s.id.clone()).collect();
    let views: Vec<String> = sc.views.iter().map(|v| v.id.clone()).collect();
    let sort = validate_sort(m, &sorts, &sc.default_sort)?;
    let view = validate_view(m, &views)?;
    let page = match m.get("page") {
        Some(v) if !v.is_null() => {
            let p = int_param(v, "page")?;
            if p <= 0 {
                return Err(ApiError::msg("page must be greater than or equal to 1"));
            }
            p
        }
        _ => 1,
    };
    let per_page = match m.get("per_page") {
        Some(v) if !v.is_null() => {
            let p = int_param(v, "per_page")?;
            if p <= 0 {
                return Err(ApiError::msg("per_page must be greater than or equal to 1"));
            }
            Some(p)
        }
        _ => None,
    };
    Ok(ResultsRequest {
        filters,
        sort,
        view,
        page,
        per_page,
    })
}

// --------------------------------------------------------------------------------------------------- task creation

fn db_err(e: String) -> ApiError {
    ApiError::internal(e)
}

struct Created {
    with_all: Vec<Value>,
    tasks: Vec<Value>,
    split: bool,
}

fn create_tasks(
    sh: &Arc<Shared>,
    sc: &ScraperDef,
    data: &Value,
    metadata: &Value,
    is_sync: bool,
) -> ApiResult<Created> {
    let all_sort_id = chrono::Utc::now().timestamp() * 10000;
    let split = sc.split_task.is_some();
    let tasks_data: Vec<Value> = match &sc.split_task {
        Some(f) => {
            let d = f(data);
            if d.is_empty() {
                return Ok(Created {
                    with_all: vec![],
                    tasks: vec![],
                    split,
                });
            }
            d
        }
        None => vec![data.clone()],
    };
    let mut all_task: Option<Value> = None;
    let mut all_id: Option<i64> = None;
    if sc.create_all_task {
        let id = sh
            .db
            .insert(&NewTask {
                status: status::PENDING,
                sort_id: all_sort_id,
                task_name: Some("All Task".into()),
                scraper_name: sc.scraper_name.clone(),
                scraper_type: sc.scraper_type.as_str().into(),
                is_all_task: true,
                is_sync,
                parent_task_id: None,
                started_at: None,
                finished_at: None,
                data: data.clone(),
                meta_data: metadata.clone(),
                result_count: 0,
            })
            .map_err(ApiError::from)?;
        let row = sh
            .db
            .get(id)?
            .ok_or_else(|| ApiError::internal("task vanished"))?;
        all_task = Some(serialize_task(&row, true, &sh.results));
        all_id = Some(id);
    }
    let cached: Vec<Option<Value>> = if sh.cache {
        tasks_data
            .iter()
            .map(|d| sh.results.get_cached(&sc.scraper_name, d).filter(truthy))
            .collect()
    } else {
        vec![None; tasks_data.len()]
    };
    let now = now_string();
    let mut ids = Vec::new();
    let mut cached_started: Option<String> = None;
    let mut cached_count = 0usize;
    for (idx, td) in tasks_data.iter().enumerate() {
        let name = sc.get_task_name.as_ref().map(|f| f(td));
        let hit = cached[idx].as_ref();
        let id = sh
            .db
            .insert(&NewTask {
                status: if hit.is_some() {
                    status::COMPLETED
                } else {
                    status::PENDING
                },
                sort_id: all_sort_id - (idx as i64 + 1),
                task_name: name,
                scraper_name: sc.scraper_name.clone(),
                scraper_type: sc.scraper_type.as_str().into(),
                is_all_task: false,
                is_sync,
                parent_task_id: all_id,
                started_at: hit.map(|_| now.clone()),
                finished_at: hit.map(|_| now.clone()),
                data: td.clone(),
                meta_data: metadata.clone(),
                result_count: hit
                    .map(|r| r.as_array().map_or(0, Vec::len) as i64)
                    .unwrap_or(0),
            })
            .map_err(ApiError::from)?;
        if let Some(r) = hit {
            sh.results.save_task(id, r).map_err(ApiError::internal)?;
            cached_count += 1;
            cached_started.get_or_insert_with(|| now.clone());
        }
        ids.push(id);
    }
    let mut tasks = Vec::new();
    for id in &ids {
        let row = sh
            .db
            .get(*id)?
            .ok_or_else(|| ApiError::internal("task vanished"))?;
        tasks.push(serialize_task(&row, true, &sh.results));
    }
    if cached_count > 0 {
        if cached_count == tasks.len() {
            if let (Some(id), Some(first)) = (all_id, &cached_started) {
                sh.db.update(
                    id,
                    &[
                        Set::StartedAt(Some(first.clone())),
                        Set::FinishedAt(Some(first.clone())),
                    ],
                    None,
                )?;
                if let Some(Value::Object(a)) = all_task.as_mut() {
                    a.insert("started_at".into(), json!(isoformat(first)));
                    a.insert("finished_at".into(), json!(isoformat(first)));
                }
            }
            println!("All Tasks Results are Returned from cache");
        } else {
            println!(
                "{cached_count} out of {} Results are Returned from cache",
                tasks.len()
            );
        }
        if let Some(id) = all_id {
            executor::complete_as_much_all_task_as_possible(
                sh,
                id,
                sc.remove_duplicates_by.as_deref(),
            )
            .map_err(db_err)?;
        }
    }
    let mut with_all = tasks.clone();
    if let Some(a) = all_task {
        with_all.insert(0, a);
    }
    Ok(Created {
        with_all,
        tasks,
        split,
    })
}

async fn create_async_one(sh: &Arc<Shared>, v: (String, Value, Value)) -> ApiResult<Value> {
    let sc = sh
        .scraper(&v.0)
        .ok_or_else(|| ApiError::internal("scraper vanished"))?;
    let c = create_tasks(sh, sc, &v.1, &v.2, false)?;
    Ok(if c.split {
        Value::Array(c.with_all)
    } else {
        c.tasks.into_iter().next().unwrap_or(Value::Null)
    })
}

async fn create_async(sh: &Arc<Shared>, body: Option<Value>) -> ApiResult<Value> {
    if let Some(Value::Array(items)) = body {
        let mut validated = Vec::new();
        for i in items {
            validated.push(validate_task_request(sh, Some(i)).await?);
        }
        let mut out = Vec::new();
        for v in validated {
            out.push(create_async_one(sh, v).await?);
        }
        Ok(Value::Array(out))
    } else {
        let v = validate_task_request(sh, body).await?;
        create_async_one(sh, v).await
    }
}

async fn wait_done(sh: &Shared, c: &Created) -> ApiResult<()> {
    let ids: Vec<i64> = if c
        .with_all
        .first()
        .is_some_and(|t| t["is_all_task"] == json!(true))
    {
        vec![c.with_all[0]["id"].as_i64().unwrap_or(0)]
    } else {
        c.tasks.iter().filter_map(|t| t["id"].as_i64()).collect()
    };
    for id in ids {
        while !sh.db.is_completed_or_failed(id)? {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    Ok(())
}

fn refetch(sh: &Shared, ids: &[i64]) -> ApiResult<Vec<Value>> {
    Ok(sh
        .db
        .get_many(ids)?
        .iter()
        .map(|t| serialize_task(t, true, &sh.results))
        .collect())
}

fn ids_of(vs: &[Value]) -> Vec<i64> {
    vs.iter().filter_map(|t| t["id"].as_i64()).collect()
}

fn final_of(sh: &Shared, c: &Created) -> ApiResult<Value> {
    if c.split {
        Ok(Value::Array(refetch(sh, &ids_of(&c.with_all))?))
    } else {
        Ok(refetch(sh, &ids_of(&c.tasks[..1.min(c.tasks.len())]))?
            .into_iter()
            .next()
            .unwrap_or(Value::Null))
    }
}

async fn create_sync(sh: &Arc<Shared>, body: Option<Value>) -> ApiResult<Value> {
    let (items, is_list) = match body {
        Some(Value::Array(a)) => (a, true),
        other => (vec![other.unwrap_or(Value::Null)], false),
    };
    let mut validated = Vec::new();
    for i in items {
        validated.push(validate_task_request(sh, Some(i)).await?);
    }
    let mut created = Vec::new();
    for v in &validated {
        let sc = sh
            .scraper(&v.0)
            .ok_or_else(|| ApiError::internal("scraper vanished"))?;
        created.push(create_tasks(sh, sc, &v.1, &v.2, true)?);
    }
    for c in &created {
        wait_done(sh, c).await?;
    }
    let mut out = Vec::new();
    for c in &created {
        out.push(final_of(sh, c)?);
    }
    Ok(if is_list {
        Value::Array(out)
    } else {
        out.into_iter().next().unwrap_or(Value::Null)
    })
}

// ---------------------------------------------------------------------------------------------------------- listing

fn page_url(page: i64, per_page: i64, with_results: bool) -> Value {
    let mut m = Map::new();
    m.insert("page".into(), json!(page));
    m.insert("per_page".into(), json!(per_page));
    if !with_results {
        m.insert("with_results".into(), json!(false));
    }
    Value::Object(m)
}

/// Python: `queryTasks`.
fn query_tasks(
    sh: &Shared,
    ui: bool,
    page: i64,
    per_page: Option<i64>,
    with_results: bool,
) -> ApiResult<Value> {
    let total = sh.db.total_count()?;
    let (per_page, page) = match per_page {
        None => (if total == 0 { 1 } else { total }, 1),
        Some(p) => (p, page),
    };
    let total_pages = ((total + per_page - 1) / per_page).max(1);
    let page = page.min(total_pages).max(1);
    let rows = sh.db.page((page - 1) * per_page, per_page)?;
    let next = if page * per_page < total {
        page_url(page + 1, per_page, with_results)
    } else {
        Value::Null
    };
    let prev = if page > 1 {
        page_url(page - 1, per_page, with_results)
    } else {
        Value::Null
    };
    let results: Vec<Value> = rows
        .iter()
        .map(|t| {
            if ui {
                serialize_ui_output_task(t)
            } else {
                serialize_task(t, with_results, &sh.results)
            }
        })
        .collect();
    Ok(
        json!({"count": total, "total_pages": total_pages, "next": next, "previous": prev, "results": results}),
    )
}

fn get_tasks(sh: &Shared, q: &HashMap<String, String>) -> ApiResult<Value> {
    let with_results = q
        .get("with_results")
        .map(|s| s.to_lowercase())
        .unwrap_or_else(|| "true".into())
        == "true";
    let per_page_s = q.get("per_page");
    let (page_s, per_page) = match per_page_s {
        Some(p) => {
            if !valid_positive(p) {
                return Err(ApiError::msg(
                    "Invalid 'per_page' parameter. It must be a positive integer.",
                ));
            }
            (q.get("page"), p.trim().parse::<i64>().ok())
        }
        None => (None, None),
    };
    let page = match page_s {
        Some(p) => {
            if !valid_positive(p) {
                return Err(ApiError::msg(
                    "Invalid 'page' parameter. It must be a positive integer.",
                ));
            }
            p.trim().parse().unwrap_or(1)
        }
        None => 1,
    };
    query_tasks(sh, false, page, per_page, with_results)
}

fn patch_task(sh: &Shared, action: &str, id: i64) -> ApiResult<()> {
    let Some(t) = sh.db.get(id)? else {
        return Ok(());
    };
    let rdb = sh.remove_duplicates_by(&t.scraper_name);
    if action == "delete" {
        executor::delete_task(sh, id, t.is_all_task, t.parent_task_id, rdb.as_deref())
            .map_err(db_err)
    } else {
        executor::abort_task(sh, id, t.is_all_task, t.parent_task_id, rdb.as_deref())
            .map_err(db_err)
    }
}

// ---------------------------------------------------------------------------------------------------------- results

fn retrieve(
    sh: &Shared,
    id: i64,
    sc: &ScraperDef,
    is_all: bool,
    req: &ResultsRequest,
) -> (bool, Option<Value>) {
    let contains_list = req
        .view
        .as_deref()
        .and_then(|v| sc.views.iter().find(|x| x.id == v))
        .is_some_and(|v| v.contains_list_field);
    let results = if is_all {
        let limit =
            if req.filters.as_ref().is_some_and(truthy) || req.sort.is_some() || contains_list {
                None
            } else {
                req.per_page.map(|p| (req.page * p) as usize)
            };
        sh.results.get_all_task(id, limit).map(Value::Array)
    } else {
        sh.results.get_task(id).ok().flatten()
    };
    (contains_list, results)
}

fn paginate(data: Vec<Value>, page: i64, per_page: Option<i64>, count: i64) -> Map<String, Value> {
    let (per_page, page) = match per_page {
        None => (if count == 0 { 1 } else { count }, 1),
        Some(p) => (p, page),
    };
    let total_pages = ((count + per_page - 1) / per_page).max(1);
    let page = page.min(total_pages).max(1);
    let start = (page - 1) * per_page;
    let end = (start + per_page).min(count);
    let next = if end < count {
        json!({"page": page + 1, "per_page": per_page})
    } else {
        Value::Null
    };
    let prev = if start > 0 {
        json!({"page": page - 1, "per_page": per_page})
    } else {
        Value::Null
    };
    let slice: Vec<Value> = data
        .into_iter()
        .skip(start as usize)
        .take((end - start).max(0) as usize)
        .collect();
    let mut m = Map::new();
    m.insert("count".into(), json!(count));
    m.insert("total_pages".into(), json!(total_pages));
    m.insert("next".into(), next);
    m.insert("previous".into(), prev);
    m.insert("results".into(), Value::Array(slice));
    m
}

/// Python: `clean_results` → the paginated map and the view's hidden fields.
fn clean_results(
    sc: &ScraperDef,
    results: Vec<Value>,
    input: &Value,
    req: &ResultsRequest,
    result_count: i64,
    contains_list: bool,
) -> ApiResult<(Map<String, Value>, Vec<String>)> {
    let results = apply_sorts(results, req.sort.as_deref(), &sc.sorts);
    let results = apply_filters(results, req.filters.as_ref(), &sc.filters)?;
    let (results, hidden) = apply_view_for_ui(results, req.view.as_deref(), &sc.views, input);
    let count = if contains_list || req.filters.as_ref().is_some_and(truthy) {
        results.len() as i64
    } else {
        result_count
    };
    Ok((paginate(results, req.page, req.per_page, count), hidden))
}

fn empty_page(results: Value) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("count".into(), json!(0));
    m.insert("total_pages".into(), json!(0));
    m.insert("next".into(), Value::Null);
    m.insert("previous".into(), Value::Null);
    m.insert("results".into(), results);
    m
}

fn task_meta(sh: &Shared, id: i64) -> ApiResult<crate::db::TaskRow> {
    sh.db.get(id)?.ok_or_else(|| ApiError::task_not_found(id))
}

fn get_task_results(sh: &Shared, id: i64, body: Option<Value>) -> ApiResult<Value> {
    let t = task_meta(sh, id)?;
    validate_scraper_name(sh, Some(&json!(t.scraper_name)))?;
    let sc = sh
        .scraper(&t.scraper_name)
        .ok_or_else(|| ApiError::internal("scraper vanished"))?;
    let req = validate_results_request(&body, sc)?;
    let (contains_list, results) = retrieve(sh, id, sc, t.is_all_task, &req);
    match results {
        Some(Value::Array(a)) => Ok(Value::Object(
            clean_results(sc, a, &t.data, &req, t.result_count, contains_list)?.0,
        )),
        other => Ok(Value::Object(empty_page(other.unwrap_or(Value::Null)))),
    }
}

fn get_ui_task_results(
    sh: &Shared,
    id: i64,
    body: Option<Value>,
    q: &HashMap<String, String>,
) -> ApiResult<Value> {
    let t = task_meta(sh, id)?;
    let display = serialize_ui_display_task(&t);
    validate_scraper_name(sh, Some(&json!(t.scraper_name)))?;
    let sc = sh
        .scraper(&t.scraper_name)
        .ok_or_else(|| ApiError::internal("scraper vanished"))?;
    let mut req = validate_results_request(&body, sc)?;
    if q.get("force_apply_first_view")
        .map(|s| s.to_lowercase())
        .as_deref()
        == Some("true")
    {
        req.view = sc.views.first().map(|v| v.id.clone());
    }
    let (contains_list, results) = retrieve(sh, id, sc, t.is_all_task, &req);
    let mut out = match results {
        Some(Value::Array(a)) => {
            let (mut page, hidden) =
                clean_results(sc, a, &t.data, &req, t.result_count, contains_list)?;
            page.insert("hidden_fields".into(), json!(hidden));
            page
        }
        other => empty_page(other.unwrap_or(Value::Null)),
    };
    out.insert("task".into(), display);
    Ok(Value::Object(out))
}

// -------------------------------------------------------------------------------------------------------- downloads

fn generate_filename(
    id: i64,
    view: &Option<String>,
    is_all: bool,
    task_name: &Option<String>,
) -> String {
    let view = view.as_deref().map(kebabcase);
    let base = if is_all {
        format!("all-task-{id}")
    } else {
        kebabcase(&create_task_name(task_name, id))
    };
    match view {
        Some(v) if !v.is_empty() => format!("{base}-{v}"),
        _ => base,
    }
}

fn to_ascii(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(deunicode::deunicode(&s.replace('ë', "e"))),
        Value::Array(a) => Value::Array(a.iter().map(to_ascii).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (deunicode::deunicode(&k.replace('ë', "e")), to_ascii(v)))
                .collect(),
        ),
        o => o.clone(),
    }
}

fn nested_to_json(rows: &[Value]) -> Vec<Map<String, Value>> {
    rows.iter()
        .map(|r| {
            r.as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                if v.is_object() || v.is_array() {
                                    Value::String(gc_utils::py_json_dumps(v))
                                } else {
                                    v.clone()
                                },
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect()
}

fn download(sh: &Shared, id: i64, body: Option<Value>) -> ApiResult<Response> {
    let t = task_meta(sh, id)?;
    let results = if t.is_all_task {
        sh.results.get_all_task(id, None).map(Value::Array)
    } else {
        sh.results.get_task(id).ok().flatten()
    };
    validate_scraper_name(sh, Some(&json!(t.scraper_name)))?;
    let Some(Value::Array(rows)) = results else {
        return Err(ApiError::msg("No Results"));
    };
    let sc = sh
        .scraper(&t.scraper_name)
        .ok_or_else(|| ApiError::internal("scraper vanished"))?;
    let m = ensure_dict(&body)?;
    let fmt = match m.get("format") {
        Some(f) if truthy(f) => match f.as_str() {
            Some("xlsx") => "excel".to_string(),
            Some(s) => s.to_lowercase(),
            None => {
                return Err(ApiError::msg(
                    "Format must be a string with at least one character",
                ))
            }
        },
        _ => "json".to_string(),
    };
    if !["json", "csv", "excel"].contains(&fmt.as_str()) {
        return Err(ApiError::msg(
            "Invalid format.  Must be one of: JSON, CSV, Excel",
        ));
    }
    let req = validate_results_request(&body, sc).map(|r| (r.filters, r.sort, r.view))?;
    let convert = match m.get("convert_to_english") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ApiError::msg("convert_to_english must be a boolean")),
    };
    let rows = apply_sorts(rows, req.1.as_deref(), &sc.sorts);
    let rows = apply_filters(rows, req.0.as_ref(), &sc.filters)?;
    let (rows, _) = apply_view_for_ui(rows, req.2.as_deref(), &sc.views, &t.data);
    let rows: Vec<Value> = if convert {
        rows.iter().map(to_ascii).collect()
    } else {
        rows
    };
    let filename = generate_filename(id, &req.2, t.is_all_task, &t.task_name);
    let fieldnames: Vec<String> = rows
        .first()
        .and_then(Value::as_object)
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let (ctype, ext, bytes): (&str, &str, Vec<u8>) = match fmt.as_str() {
        "json" => (
            "application/json",
            "json",
            gc_utils::py_json_dumps(&Value::Array(rows)).into_bytes(),
        ),
        "csv" => (
            "text/csv",
            "csv",
            gc_utils::bt::csv_text(&nested_to_json(&rows), &fieldnames).into_bytes(),
        ),
        _ => (
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "xlsx",
            gc_utils::bt::excel_bytes(
                &Value::Array(
                    nested_to_json(&rows)
                        .into_iter()
                        .map(Value::Object)
                        .collect(),
                ),
                true,
            )?,
        ),
    };
    let mut r = (StatusCode::OK, bytes).into_response();
    r.headers_mut().insert(
        "Content-Type",
        HeaderValue::from_str(ctype).map_err(ApiError::internal)?,
    );
    r.headers_mut().insert(
        "Content-Disposition",
        HeaderValue::from_str(&format!("attachment; filename=\"{filename}.{ext}\""))
            .map_err(ApiError::internal)?,
    );
    add_cors(r.headers_mut(), true);
    Ok(r)
}

// ------------------------------------------------------------------------------------------------------ UI polling

fn is_any_task_finished(sh: &Shared, body: Option<Value>) -> ApiResult<Value> {
    let m = ensure_dict(&body)?;
    if !is_list_of_ints(m.get("pending_task_ids")) {
        return Err(ApiError::msg(
            "'pending_task_ids' must be a list of integers",
        ));
    }
    if !is_list_of_ints(m.get("progress_task_ids")) {
        return Err(ApiError::msg(
            "'progress_task_ids' must be a list of integers",
        ));
    }
    let bad = || {
        ApiError::msg(
            "'all_tasks' must be a list of dictionaries with 'id' and 'result_count' keys",
        )
    };
    let Some(Value::Array(all)) = m.get("all_tasks") else {
        return Err(bad());
    };
    let mut all_tasks = Vec::new();
    for t in all {
        let Some(o) = t.as_object() else {
            return Err(bad());
        };
        let id = o
            .get("id")
            .and_then(as_int)
            .filter(|n| *n > 0)
            .ok_or_else(bad)?;
        let rc = o
            .get("result_count")
            .and_then(as_int)
            .filter(|n| *n >= 0)
            .ok_or_else(bad)?;
        all_tasks.push((id, rc));
    }
    let ints = |k: &str| -> Vec<i64> {
        m[k].as_array()
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default()
    };
    Ok(
        json!({"result": sh.db.any_finished(&ints("pending_task_ids"), &ints("progress_task_ids"), &all_tasks)?}),
    )
}

fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

fn is_task_updated(sh: &Shared, body: Option<Value>) -> ApiResult<Value> {
    let m = ensure_dict(&body)?;
    let id = m
        .get("task_id")
        .and_then(as_int)
        .filter(|n| *n > 0)
        .ok_or_else(|| ApiError::msg("'task_id' must be a valid integer"))?;
    let qs = match m.get("status") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => {
            return Err(ApiError::msg(
                "'status' must be a string with at least one character",
            ))
        }
    };
    let last = m
        .get("last_updated")
        .and_then(Value::as_str)
        .and_then(parse_iso)
        .ok_or_else(|| ApiError::msg("'last_updated' must be in valid ISO 8601 format"))?;
    let (updated, st) = sh
        .db
        .updated(id)?
        .ok_or_else(|| ApiError::task_not_found(id))?;
    let updated =
        crate::db::parse_ts(&updated).ok_or_else(|| ApiError::internal("bad timestamp"))?;
    Ok(json!({"result": updated > last || st != qs}))
}

/// `datetime.fromisoformat(s).replace(tzinfo=None)`.
fn parse_iso(s: &str) -> Option<chrono::NaiveDateTime> {
    let s = s.trim().trim_end_matches('Z');
    let s = match s.rfind(['+', '-']) {
        Some(i) if i > 10 && s[i..].contains(':') => &s[..i],
        _ => s,
    };
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f"))
        .ok()
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
        })
}
