//! The scrapers, filters, sorts and views of the server oracle (`tests/fixtures/gen/server_oracle/oracle_server.py`),
//! shared by `tests/oracle.rs` and `examples/oracle_server.rs`.
#![allow(dead_code)]

use gc_core::{Error, Task};
use gc_server::{Filter, ScraperSpec, Server, Sort, View, ViewField};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// Same as the Python oracle: a stand-in for `botasaurus-controls`.
struct StubControls;
impl gc_server::Controls for StubControls {
    fn validate(&self, _: &str, _: &str, data: &Value) -> Result<gc_server::Validation, String> {
        let mut errors = serde_json::Map::new();
        if data.get("invalid").is_some_and(gc_server::filters::truthy) {
            errors.insert("q".into(), json!(["q is required"]));
        }
        let metadata = data
            .get("meta")
            .filter(|m| m.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        Ok(gc_server::Validation {
            errors,
            data: data.clone(),
            metadata,
        })
    }
    fn describe(&self) -> String {
        "stub".into()
    }
}

/// The server under test, with its data in `dir`.
pub fn server(dir: &str) -> Result<Server, String> {
    let scrape = Task::named("scrape", |data: Value| async move {
        let q = data["q"].as_str().unwrap_or("").to_string();
        let delay = match q.as_str() {
            "b" | "z2" => 400,
            "bad" => 800,
            _ => 0,
        };
        tokio::time::sleep(Duration::from_millis(delay)).await;
        if data.get("fail").is_some_and(gc_server::filters::truthy) {
            return Err(Error::Custom("scrape failed".into()));
        }
        let count = data.get("count").and_then(Value::as_i64).unwrap_or(5);
        Ok(Value::Array((0..count).map(|i| json!({"name": format!("{q}-{i}"), "n": i, "price": i as f64 * 1.5, "active": i % 2 == 0, "tags": ["a", "b"], "info": {"k": i}})).collect()))
    });
    let plain = Task::named(
        "plain",
        |data: Value| async move { Ok(json!({"echo": data})) },
    );

    let overview = View::new(
        "Overview",
        vec![
            ViewField::field("name"),
            ViewField::field_with(
                "price",
                None,
                Some(Arc::new(|a| json!(a[0].as_f64().unwrap_or(0.0) * 2.0))),
                None,
            ),
            ViewField::custom("label", |a| {
                json!(a[0]["name"].as_str().unwrap_or("").to_uppercase())
            }),
            ViewField::expand_dict(
                "info",
                vec![ViewField::field_with("k", Some("kk"), None, None)],
            )?,
        ],
    )?;
    let tags = View::new(
        "Tags",
        vec![
            ViewField::field("name"),
            ViewField::expand_list(
                "tags",
                vec![ViewField::custom("tag", |a| {
                    json!(a[0].as_str().unwrap_or("").to_uppercase())
                })],
            )?,
        ],
    )?;

    let spec = ScraperSpec::from_task("scrape", scrape)
        .input_js("function getInput(controls){}")
        .create_all_task(true)
        .split_task(|d| {
            let count = d.get("count").cloned().unwrap_or(json!(5));
            // python: d.get("fail") and x == "bad"
            let fail = d.get("fail").cloned().unwrap_or(Value::Null);
            d["queries"].as_array().cloned().unwrap_or_default().into_iter().map(|x| json!({"q": x, "count": count, "fail": if gc_server::filters::truthy(&fail) { json!(x == json!("bad")) } else { fail.clone() }})).collect()
        })
        .get_task_name(|d| format!("Task {}", d["q"].as_str().unwrap_or("")))
        .filters(vec![
            Filter::min_number_input("price"),
            Filter::max_number_input("price"),
            Filter::is_true_checkbox("active"),
            Filter::search_text_input("name"),
            Filter::bool_select_dropdown("active", false, false),
            Filter::multi_select_dropdown("name", vec![json!({"value": "a-1", "label": "A1"}), json!({"value": "a-2", "label": "A2"})])?,
            Filter::single_select_dropdown("name", vec![json!({"value": "a-1", "label": "A1"})])?,
        ])
        .sorts(vec![Sort::numeric_ascending("price"), Sort::numeric_descending("price").default(), Sort::alphabetic_ascending("name"), Sort::true_first("active")])
        .views(vec![overview, tags])
        .remove_duplicates_by("name");

    Ok(Server::new()
        .data_dir(dir)
        .controls(Arc::new(StubControls))
        .add_scraper(spec)?
        .add_scraper(
            ScraperSpec::from_task("plain", plain).input_js("function getInput(controls){}"),
        )?
        .configure("T", "H", "D", json!({"text": "r", "link": "l"}), "R")?
        .set_rate_limit(1, 30, 5))
}
