//! Result views. Python: `botasaurus_server/views.py` (`Field`, `CustomField`, `ExpandDictField`, `ExpandListField`, `View`).
//!
//! `map` closures receive their context as a slice, in Python's argument order: for a top-level `Field` `[value, record]`;
//! for a `CustomField` `[record]`; inside an `ExpandDictField` `[value, nested, record]` / `[nested, record]`; inside an
//! `ExpandListField` `[value, item, record]` / `[item, record]`; a dict nested in a list `[value, nested, item, record]` /
//! `[nested, item, record]`.

use crate::casefy::snakecase;
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub type MapFn = Arc<dyn Fn(&[&Value]) -> Value + Send + Sync>;
pub type ShowIf = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

#[derive(Clone)]
pub enum ViewField {
    Field {
        key: String,
        output_key: String,
        map: Option<MapFn>,
        show_if: Option<ShowIf>,
    },
    Custom {
        key: String,
        map: MapFn,
        show_if: Option<ShowIf>,
    },
    ExpandDict {
        key: String,
        fields: Vec<ViewField>,
        show_if: Option<ShowIf>,
    },
    ExpandList {
        key: String,
        fields: Vec<ViewField>,
        show_if: Option<ShowIf>,
    },
}

impl ViewField {
    pub fn field(key: &str) -> Self {
        ViewField::Field {
            key: key.into(),
            output_key: key.into(),
            map: None,
            show_if: None,
        }
    }
    /// Python: `Field(key, output_key=..., map=..., show_if=...)`.
    pub fn field_with(
        key: &str,
        output_key: Option<&str>,
        map: Option<MapFn>,
        show_if: Option<ShowIf>,
    ) -> Self {
        ViewField::Field {
            key: key.into(),
            output_key: output_key.unwrap_or(key).into(),
            map,
            show_if,
        }
    }
    pub fn custom(key: &str, map: impl Fn(&[&Value]) -> Value + Send + Sync + 'static) -> Self {
        ViewField::Custom {
            key: key.into(),
            map: Arc::new(map),
            show_if: None,
        }
    }
    /// `fields` may only contain `Field`/`CustomField`.
    pub fn expand_dict(key: &str, fields: Vec<ViewField>) -> Result<Self, String> {
        if fields
            .iter()
            .any(|f| !matches!(f, ViewField::Field { .. } | ViewField::Custom { .. }))
        {
            return Err(format!(
                "ExpandDictField '{key}' can only contain Field and CustomField"
            ));
        }
        Ok(ViewField::ExpandDict {
            key: key.into(),
            fields,
            show_if: None,
        })
    }
    /// `fields` may contain `Field`/`CustomField`/`ExpandDictField`.
    pub fn expand_list(key: &str, fields: Vec<ViewField>) -> Result<Self, String> {
        if fields
            .iter()
            .any(|f| matches!(f, ViewField::ExpandList { .. }))
        {
            return Err(format!(
                "ExpandListField '{key}' can only contain Field, CustomField and ExpandDictField"
            ));
        }
        Ok(ViewField::ExpandList {
            key: key.into(),
            fields,
            show_if: None,
        })
    }
    pub fn show_if(mut self, f: impl Fn(&Value) -> bool + Send + Sync + 'static) -> Self {
        let f: ShowIf = Arc::new(f);
        match &mut self {
            ViewField::Field { show_if, .. }
            | ViewField::Custom { show_if, .. }
            | ViewField::ExpandDict { show_if, .. }
            | ViewField::ExpandList { show_if, .. } => *show_if = Some(f),
        }
        self
    }

    fn output_key(&self) -> &str {
        match self {
            ViewField::Field { output_key, .. } => output_key,
            ViewField::Custom { key, .. } => key,
            ViewField::ExpandDict { key, .. } | ViewField::ExpandList { key, .. } => key,
        }
    }
}

#[derive(Clone)]
pub struct View {
    pub name: String,
    pub id: String,
    pub fields: Vec<ViewField>,
    pub contains_list_field: bool,
}

impl View {
    /// Python: `View(name, fields)` — at most one `ExpandListField`.
    pub fn new(name: &str, fields: Vec<ViewField>) -> Result<View, String> {
        let lists = fields
            .iter()
            .filter(|f| matches!(f, ViewField::ExpandList { .. }))
            .count();
        if lists > 1 {
            return Err(format!(
                "View '{name}' can only contain a maximum of one ExpandListField"
            ));
        }
        Ok(View {
            name: name.into(),
            id: snakecase(name),
            fields,
            contains_list_field: lists == 1,
        })
    }

    /// Python: `to_json()` — `{id, label, fields: [{key}]}` with nested fields flattened.
    pub fn to_json(&self) -> Value {
        fn flat(fields: &[ViewField], out: &mut Vec<Value>) {
            for f in fields {
                match f {
                    ViewField::Field { .. } | ViewField::Custom { .. } => {
                        out.push(json!({"key": f.output_key()}))
                    }
                    ViewField::ExpandDict { fields, .. } | ViewField::ExpandList { fields, .. } => {
                        flat(fields, out)
                    }
                }
            }
        }
        let mut fields = Vec::new();
        flat(&self.fields, &mut fields);
        json!({"id": self.id, "label": self.name, "fields": fields})
    }
}

fn as_dict(v: Option<&Value>) -> Option<&Map<String, Value>> {
    v.and_then(Value::as_object)
}

/// Python `get_fields`: the fields shown for `input_data`, collecting the output keys of hidden ones.
fn visible(fields: &[ViewField], input: &Value, hidden: &mut Vec<String>) -> Vec<ViewField> {
    let mut out = Vec::new();
    let shows = |s: &Option<ShowIf>| s.as_ref().is_none_or(|f| f(input));
    for f in fields {
        match f {
            ViewField::Field { .. } | ViewField::Custom { .. } => {
                let show_if = match f {
                    ViewField::Field { show_if, .. } | ViewField::Custom { show_if, .. } => show_if,
                    _ => unreachable!(),
                };
                if shows(show_if) {
                    out.push(f.clone());
                } else {
                    hidden.push(f.output_key().to_string());
                }
            }
            ViewField::ExpandDict {
                key,
                fields,
                show_if,
            } => {
                if shows(show_if) {
                    out.push(ViewField::ExpandDict {
                        key: key.clone(),
                        fields: visible(fields, input, hidden),
                        show_if: None,
                    });
                } else {
                    hidden.extend(fields.iter().map(|i| i.output_key().to_string()));
                }
            }
            ViewField::ExpandList {
                key,
                fields,
                show_if,
            } => {
                if shows(show_if) {
                    out.push(ViewField::ExpandList {
                        key: key.clone(),
                        fields: visible(fields, input, hidden),
                        show_if: None,
                    });
                } else {
                    for i in fields {
                        match i {
                            ViewField::Field { .. } | ViewField::Custom { .. } => {
                                hidden.push(i.output_key().to_string())
                            }
                            ViewField::ExpandDict { fields, .. }
                            | ViewField::ExpandList { fields, .. } => {
                                hidden.extend(fields.iter().map(|n| n.output_key().to_string()))
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn nested_values(record: &Value, field: &ViewField, ctx_tail: &[&Value]) -> Map<String, Value> {
    // `ctx_tail` = what follows the nested dict in the map's context: [record] or [item, record].
    let ViewField::ExpandDict { key, fields, .. } = field else {
        return Map::new();
    };
    let nested = record.get(key);
    let mut out = Map::new();
    for nf in fields {
        let v = match as_dict(nested) {
            None => Value::Null,
            Some(d) => {
                let nv = Value::Object(d.clone());
                match nf {
                    ViewField::Field { key, map, .. } => {
                        let value = d.get(key).cloned().unwrap_or(Value::Null);
                        match map {
                            Some(m) => {
                                let mut ctx: Vec<&Value> = vec![&value, &nv];
                                ctx.extend_from_slice(ctx_tail);
                                m(&ctx)
                            }
                            None => value,
                        }
                    }
                    ViewField::Custom { map, .. } => {
                        let mut ctx: Vec<&Value> = vec![&nv];
                        ctx.extend_from_slice(ctx_tail);
                        map(&ctx)
                    }
                    _ => Value::Null,
                }
            }
        };
        out.insert(nf.output_key().to_string(), v);
    }
    out
}

/// Python: `perform_apply_view(results, view, input_data)` → (rows, hidden_fields).
pub fn apply_view(
    results: &[Value],
    view: &View,
    input_data: Option<&Value>,
) -> (Vec<Value>, Vec<String>) {
    let mut hidden = Vec::new();
    let fields = match input_data {
        Some(i) => visible(&view.fields, i, &mut hidden),
        None => view.fields.clone(),
    };
    let mut out = Vec::new();
    for record in results {
        let mut rows: Vec<Map<String, Value>> = vec![Map::new()];
        for f in &fields {
            match f {
                ViewField::Field {
                    key,
                    output_key,
                    map,
                    ..
                } => {
                    let value = record.get(key).cloned().unwrap_or(Value::Null);
                    let r = match map {
                        Some(m) => m(&[&value, record]),
                        None => value,
                    };
                    for row in &mut rows {
                        row.insert(output_key.clone(), r.clone());
                    }
                }
                ViewField::Custom { key, map, .. } => {
                    let r = map(&[record]);
                    for row in &mut rows {
                        row.insert(key.clone(), r.clone());
                    }
                }
                ViewField::ExpandDict { .. } => {
                    let vals = nested_values(record, f, &[record]);
                    for row in &mut rows {
                        row.extend(vals.clone());
                    }
                }
                ViewField::ExpandList {
                    key, fields: nfs, ..
                } => {
                    let items = record
                        .get(key)
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut expanded = Vec::new();
                    for item in &items {
                        for base in &rows {
                            let mut row = base.clone();
                            for nf in nfs {
                                match nf {
                                    ViewField::Field {
                                        key,
                                        output_key,
                                        map,
                                        ..
                                    } => {
                                        let value = item.get(key).cloned().unwrap_or(Value::Null);
                                        let r = match map {
                                            Some(m) => m(&[&value, item, record]),
                                            None => value,
                                        };
                                        row.insert(output_key.clone(), r);
                                    }
                                    ViewField::Custom { key, map, .. } => {
                                        row.insert(key.clone(), map(&[item, record]));
                                    }
                                    ViewField::ExpandDict { .. } => {
                                        // the nested dict lives on the list item
                                        row.extend(nested_values(item, nf, &[item, record]));
                                    }
                                    ViewField::ExpandList { .. } => {}
                                }
                            }
                            expanded.push(row);
                        }
                    }
                    rows = expanded;
                }
            }
        }
        out.extend(rows.into_iter().map(Value::Object));
    }
    (out, hidden)
}

/// Python: `_apply_view_for_ui(results, view, views, input_data)`.
pub fn apply_view_for_ui(
    results: Vec<Value>,
    view: Option<&str>,
    views: &[View],
    input_data: &Value,
) -> (Vec<Value>, Vec<String>) {
    match view.and_then(|id| views.iter().find(|v| v.id == id)) {
        Some(v) => apply_view(&results, v, Some(input_data)),
        None => (results, vec![]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec() -> Value {
        json!({"name": "x", "price": 2, "info": {"k": 7, "z": 1}, "tags": ["a", "b"], "items": [{"n": 1, "d": {"q": 5}}, {"n": 2, "d": {"q": 6}}]})
    }

    #[test]
    fn plain_fields_maps_and_custom() {
        let v = View::new(
            "My View",
            vec![
                ViewField::field("name"),
                ViewField::field_with(
                    "price",
                    Some("p"),
                    Some(Arc::new(|a| json!(a[0].as_i64().unwrap() * 2))),
                    None,
                ),
                ViewField::custom("up", |a| {
                    json!(a[0]["name"].as_str().unwrap().to_uppercase())
                }),
            ],
        )
        .unwrap();
        assert_eq!(v.id, "my_view");
        let (rows, hidden) = apply_view(&[rec()], &v, None);
        assert_eq!(rows, vec![json!({"name": "x", "p": 4, "up": "X"})]);
        assert!(hidden.is_empty());
        assert_eq!(
            v.to_json(),
            json!({"id": "my_view", "label": "My View", "fields": [{"key": "name"}, {"key": "p"}, {"key": "up"}]})
        );
    }

    #[test]
    fn expand_dict_and_list() {
        let dict = ViewField::expand_dict(
            "info",
            vec![
                ViewField::field_with("k", Some("kk"), None, None),
                ViewField::field("missing"),
            ],
        )
        .unwrap();
        let v = View::new("d", vec![ViewField::field("name"), dict]).unwrap();
        assert_eq!(
            apply_view(&[rec()], &v, None).0,
            vec![json!({"name": "x", "kk": 7, "missing": null})]
        );
        let list = ViewField::expand_list(
            "tags",
            vec![ViewField::custom("tag", |a| {
                json!(a[0].as_str().unwrap().to_uppercase())
            })],
        );
        assert!(list.is_ok());
        let v = View::new("l", vec![ViewField::field("name"), list.unwrap()]).unwrap();
        assert!(v.contains_list_field);
        // each tag is a dict-less string item here: CustomField gets the item itself
        let rows = apply_view(&[rec()], &v, None).0;
        assert_eq!(
            rows,
            vec![
                json!({"name": "x", "tag": "A"}),
                json!({"name": "x", "tag": "B"})
            ]
        );
        let nested = ViewField::expand_list(
            "items",
            vec![
                ViewField::field("n"),
                ViewField::expand_dict("d", vec![ViewField::field("q")]).unwrap(),
            ],
        )
        .unwrap();
        let v = View::new("n", vec![nested]).unwrap();
        assert_eq!(
            apply_view(&[rec()], &v, None).0,
            vec![json!({"n": 1, "q": 5}), json!({"n": 2, "q": 6})]
        );
        let empty = json!({"items": []});
        assert!(
            apply_view(&[empty], &v, None).0.is_empty(),
            "an empty list drops the record, as upstream"
        );
        assert!(View::new(
            "x",
            vec![
                ViewField::expand_list("a", vec![]).unwrap(),
                ViewField::expand_list("b", vec![]).unwrap()
            ]
        )
        .is_err());
    }

    #[test]
    fn show_if_hides_fields_and_reports_them() {
        let v = View::new(
            "s",
            vec![
                ViewField::field("name"),
                ViewField::field("price").show_if(|i| i["full"] == json!(true)),
            ],
        )
        .unwrap();
        let (rows, hidden) = apply_view(&[rec()], &v, Some(&json!({"full": false})));
        assert_eq!(rows, vec![json!({"name": "x"})]);
        assert_eq!(hidden, vec!["price"]);
        assert_eq!(
            apply_view(&[rec()], &v, Some(&json!({"full": true}))).0[0]["price"],
            2
        );
    }
}
