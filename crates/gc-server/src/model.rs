//! Task → JSON, as botasaurus_server's `models.py` serialises it.

use crate::db::{isoformat, parse_ts, status, TaskRow};
use crate::results::TaskResults;
use chrono::Utc;
use serde_json::{json, Map, Value};

pub fn create_task_name(task_name: &Option<String>, id: i64) -> String {
    match task_name {
        Some(n) => n.clone(),
        None => format!("Task {id}"),
    }
}

/// Python `calculate_duration`: seconds with two decimals; `0` (an int) when it is exactly zero; `None` before the start.
pub fn calculate_duration(started: &Option<String>, finished: &Option<String>) -> Value {
    let Some(start) = started.as_deref().and_then(parse_ts) else {
        return Value::Null;
    };
    let end = finished
        .as_deref()
        .and_then(parse_ts)
        .unwrap_or_else(|| Utc::now().naive_utc());
    let secs = (end - start).num_microseconds().unwrap_or(0) as f64 / 1e6;
    if secs == 0.0 {
        return json!(0);
    }
    let rounded: f64 = format!("{secs:.2}").parse().unwrap_or(secs);
    json!(rounded)
}

fn iso(s: &Option<String>) -> Value {
    s.as_deref()
        .map(|s| Value::String(isoformat(s)))
        .unwrap_or(Value::Null)
}

/// Python `serialize_task(obj, with_result)`.
pub fn serialize_task(t: &TaskRow, with_result: bool, results: &TaskResults) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(t.id));
    m.insert("status".into(), json!(t.status));
    m.insert(
        "task_name".into(),
        json!(create_task_name(&t.task_name, t.id)),
    );
    m.insert("scraper_name".into(), json!(t.scraper_name));
    m.insert("scraper_type".into(), json!(t.scraper_type));
    m.insert("is_all_task".into(), json!(t.is_all_task));
    m.insert("is_sync".into(), json!(t.is_sync));
    m.insert("parent_task_id".into(), json!(t.parent_task_id));
    m.insert(
        "duration".into(),
        calculate_duration(&t.started_at, &t.finished_at),
    );
    m.insert("started_at".into(), iso(&t.started_at));
    m.insert("finished_at".into(), iso(&t.finished_at));
    m.insert("data".into(), t.data.clone());
    m.insert("metadata".into(), t.meta_data.clone());
    if with_result {
        let result = if t.status == status::PENDING {
            Value::Null
        } else if t.status != status::IN_PROGRESS || t.is_all_task {
            if t.is_all_task {
                results
                    .get_all_task(t.id, None)
                    .map(Value::Array)
                    .unwrap_or(Value::Null)
            } else {
                results.get_task(t.id).ok().flatten().unwrap_or(Value::Null)
            }
        } else {
            Value::Null
        };
        m.insert("result".into(), result);
    }
    m.insert("result_count".into(), json!(t.result_count));
    m.insert("created_at".into(), json!(isoformat(&t.created_at)));
    m.insert("updated_at".into(), json!(isoformat(&t.updated_at)));
    Value::Object(m)
}

/// Python `serialize_ui_output_task`.
pub fn serialize_ui_output_task(t: &TaskRow) -> Value {
    json!({
        "id": t.id,
        "status": t.status,
        "task_name": create_task_name(&t.task_name, t.id),
        "result_count": t.result_count,
        "is_all_task": t.is_all_task,
        "started_at": iso(&t.started_at),
        "finished_at": iso(&t.finished_at),
    })
}

/// Python `serialize_ui_display_task`.
pub fn serialize_ui_display_task(t: &TaskRow) -> Value {
    json!({"scraper_name": t.scraper_name, "status": t.status, "updated_at": json!(isoformat(&t.updated_at))})
}

/// Python `clean_data` (`cleaners.py`): everything becomes a list of dicts sharing the same keys.
pub fn clean_data(data: &Value) -> Vec<Value> {
    let items: Vec<Value> = match data {
        Value::Null => vec![],
        Value::Array(a) => a
            .iter()
            .filter(|i| !i.is_null())
            .map(|i| {
                if i.is_object() {
                    i.clone()
                } else {
                    json!({"data": i})
                }
            })
            .collect(),
        Value::Object(_) => vec![data.clone()],
        other => vec![json!({"data": other})],
    };
    normalize_dicts_by_fieldnames(items)
}

/// Python `normalize_dicts_by_fieldnames`.
pub fn normalize_dicts_by_fieldnames(items: Vec<Value>) -> Vec<Value> {
    let mut names: Vec<String> = Vec::new();
    for i in &items {
        if let Some(o) = i.as_object() {
            for k in o.keys() {
                if !names.contains(k) {
                    names.push(k.clone());
                }
            }
        }
    }
    items
        .into_iter()
        .map(|i| {
            let o = i.as_object().cloned().unwrap_or_default();
            Value::Object(
                names
                    .iter()
                    .map(|k| (k.clone(), o.get(k).cloned().unwrap_or(Value::Null)))
                    .collect(),
            )
        })
        .collect()
}

/// Python `remove_duplicates_by_key`: keep the first record per value of `key`; records without the key are kept.
pub fn remove_duplicates_by_key(items: Vec<Value>, key: &str) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|d| match d.get(key) {
            Some(v) => seen.insert(gc_utils::py_json_dumps(v)),
            None => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_data_matches_cleaners_py() {
        assert_eq!(clean_data(&Value::Null), Vec::<Value>::new());
        assert_eq!(clean_data(&json!({"a": 1})), vec![json!({"a": 1})]);
        assert_eq!(
            clean_data(&json!([{"a": 1}, null, 5, {"b": 2}])),
            vec![
                json!({"a": 1, "data": null, "b": null}),
                json!({"a": null, "data": 5, "b": null}),
                json!({"a": null, "data": null, "b": 2})
            ]
        );
        assert_eq!(clean_data(&json!("x")), vec![json!({"data": "x"})]);
    }

    #[test]
    fn duplicates_keep_first_and_keyless() {
        let v = remove_duplicates_by_key(
            vec![
                json!({"n": 1, "i": 0}),
                json!({"n": 1, "i": 1}),
                json!({"i": 2}),
                json!({"n": 2, "i": 3}),
            ],
            "n",
        );
        assert_eq!(
            v.iter()
                .map(|x| x["i"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            vec![0, 2, 3]
        );
    }

    #[test]
    fn duration_formats() {
        assert_eq!(calculate_duration(&None, &None), Value::Null);
        let a = Some("2026-01-01 00:00:00.000000".to_string());
        assert_eq!(calculate_duration(&a, &a), json!(0));
        assert_eq!(
            calculate_duration(&a, &Some("2026-01-01 00:00:01.236000".into())),
            json!(1.24)
        );
    }
}
