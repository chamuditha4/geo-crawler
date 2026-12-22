//! Every `cl` function against the outputs of the REAL Python `cl.py` (tests/fixtures/gen/gen_cl.py).
use gc_utils::cl::{self, Key, LdFilter, SelectOpts};
use gc_utils::soupify;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

fn golden() -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/cl_golden.json");
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn keys(args: &[Value]) -> Vec<Key> {
    args.iter()
        .map(|a| {
            a.as_i64()
                .map(Key::Index)
                .unwrap_or_else(|| Key::Name(s(a).to_string()))
        })
        .collect()
}
fn strings(v: Vec<String>) -> Value {
    json!(v)
}
fn obj(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}
fn py_str(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn run(f: &str, a: &[Value], kw: &Map<String, Value>) -> Value {
    let a0 = a.first().cloned().unwrap_or(Value::Null);
    match f {
        "snakecase" => {
            let kt: Vec<String> = kw
                .get("keep_together")
                .and_then(Value::as_array)
                .map(|x| x.iter().map(|y| s(y).to_string()).collect())
                .unwrap_or_default();
            json!(cl::snakecase(
                s(&a0),
                &kt.iter().map(String::as_str).collect::<Vec<_>>()
            ))
        }
        "camelcase" => json!(cl::camelcase(s(&a0))),
        "snakecase_keys" => cl::snakecase_keys(&a0),
        "camelcase_keys" => cl::camelcase_keys(&a0),
        "select" => {
            let default = kw.get("default").cloned();
            let max_depth = kw
                .get("max_depth")
                .and_then(Value::as_u64)
                .map(|m| m as usize);
            cl::select(
                &a0,
                &keys(&a[1..]),
                &SelectOpts {
                    default,
                    max_depth,
                    ..Default::default()
                },
            )
        }
        "extract_numbers" => json!(cl::extract_numbers(&a0)),
        "extract_number" => cl::extract_number(&a0),
        "extract_links" => strings(a0.as_str().map(cl::extract_links).unwrap_or_default()),
        "extract_emails" => strings(a0.as_str().map(cl::extract_emails).unwrap_or_default()),
        "extract_otps" => strings(a0.as_str().map(cl::extract_otps).unwrap_or_default()),
        "extract_email_verification_links" => strings(
            a0.as_str()
                .map(cl::extract_email_verification_links)
                .unwrap_or_default(),
        ),
        "extract_path_from_link" => a0
            .as_str()
            .map(|l| json!(cl::extract_path_from_link(l)))
            .unwrap_or(Value::Null),
        "extract_domain_from_link" => a0
            .as_str()
            .map(|l| json!(cl::extract_domain_from_link(l)))
            .unwrap_or(Value::Null),
        "is_email_verification_link" => json!(cl::is_email_verification_link(s(&a0))),
        "wrap_in_dict" => {
            let names: Vec<&str> = a[1..].iter().map(s).collect();
            cl::wrap_in_dict(if a0.is_null() { None } else { Some(&a0) }, &names)
                .unwrap_or(Value::Null)
        }
        "extract_from_dict" => cl::extract_from_dict(&a0, &keys(&a[1..])),
        "join_link" => {
            let path = a.get(1).and_then(Value::as_str);
            let q: Vec<(String, String)> = a
                .get(2)
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), py_str(v))).collect())
                .unwrap_or_default();
            json!(cl::join_link(
                s(&a0),
                path,
                &q.iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect::<Vec<_>>()
            ))
        }
        "join_dicts" => cl::join_dicts(a),
        "join_with_commas" => json!(cl::join_with_commas(a)),
        "join_with_newlines" => json!(cl::join_with_newlines(a)),
        "trim_and_collapse_spaces" => a0
            .as_str()
            .map(|t| json!(cl::trim_and_collapse_spaces(t)))
            .unwrap_or(Value::Null),
        "link_matches_path" => json!(cl::link_matches_path(&a0, s(&a[1]))),
        "filter_links_by_path" => match a0.as_array() {
            Some(l) => cl::filter_links_by_path(l, s(&a[1]))
                .map(Value::from)
                .unwrap_or(Value::Null),
            None => Value::Null,
        },
        "pluralize" => match (a0.as_str(), a[1].as_array()) {
            (Some(w), Some(items)) => json!(cl::pluralize(w, items.len())),
            _ => Value::Null,
        },
        "flatten_list" => json!(cl::flatten_list(&a0)),
        "sort_object_by_keys" => {
            let ordered: Vec<&str> = a[1..].iter().map(s).collect();
            Value::Object(cl::sort_object_by_keys(
                &obj(&a0),
                &ordered,
                kw.get("reverse").and_then(Value::as_bool).unwrap_or(false),
            ))
        }
        "rename_keys" => {
            let m = obj(&a[1]);
            let pairs: Vec<(&str, &str)> = m.iter().map(|(k, v)| (k.as_str(), s(v))).collect();
            Value::Object(cl::rename_keys(&obj(&a0), &pairs))
        }
        "base64_decode" => json!(cl::base64_decode(s(&a0)).unwrap()),
        other => panic!("golden case for unported function {other}"),
    }
}

/// `serde_json` keeps key order (preserve_order); Python dicts do too, and order is part of the contract
/// for `sort_object_by_keys`, so compare the serialised text, not just the value.
#[test]
fn every_function_matches_python() {
    let g = golden();
    let cases = g["cases"].as_array().unwrap();
    assert!(cases.len() > 150);
    let mut failures = vec![];
    for c in cases {
        let (f, args) = (s(&c["fn"]), c["args"].as_array().unwrap());
        let kw = c["kw"].as_object().cloned().unwrap_or_default();
        let got = std::panic::catch_unwind(|| run(f, args, &kw))
            .unwrap_or(Value::String("<PANIC>".into()));
        if gc_utils::py_json_dumps(&got) != gc_utils::py_json_dumps(&c["out"]) {
            failures.push(format!(
                "{f}({args:?}, {kw:?})\n    python: {}\n    rust:   {}",
                gc_utils::py_json_dumps(&c["out"]),
                gc_utils::py_json_dumps(&got)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ from Python:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn html_extractors_match_python() {
    let g = golden();
    let sc = &g["soup"];
    let soup = soupify(s(&sc["html"]));
    assert_eq!(
        json!(cl::extract_ld_json(&soup, &LdFilter::None)),
        sc["ld_all"]
    );
    assert_eq!(
        json!(cl::extract_ld_json(&soup, &LdFilter::Key("@type"))),
        sc["ld_key"]
    );
    assert_eq!(
        json!(cl::extract_ld_json(
            &soup,
            &LdFilter::KeyValue("@type", json!("Person"))
        )),
        sc["ld_kv"]
    );
    let f = |d: &Value| d["name"] == "B";
    assert_eq!(
        json!(cl::extract_ld_json(&soup, &LdFilter::Func(&f))),
        sc["ld_func_name_B"]
    );
    for (prop, key) in [
        ("og:image", "meta_image"),
        ("og:title", "meta_title"),
        ("og:nope", "meta_missing"),
    ] {
        let got = cl::extract_meta_content(&soup, prop)
            .map(Value::from)
            .unwrap_or(Value::Null);
        assert_eq!(got, sc[key], "meta {prop}");
    }
}
