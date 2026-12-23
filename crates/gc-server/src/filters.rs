//! Result filters. Python: `botasaurus_server/filters.py` (same class names, ids `"{field}_{snake_class_name}"`,
//! labels and semantics, including its quirks).

use crate::casefy::{snakecase, titlecase};
use crate::error::{ApiError, ApiResult};
use gc_utils::py_json_dumps_indent;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterKind {
    MinNumberInput,
    MaxNumberInput,
    IsTrueCheckbox,
    IsFalseCheckbox,
    IsNullCheckbox,
    IsNotNullCheckbox,
    IsTruthyCheckbox,
    IsFalsyCheckbox,
    SingleSelectDropdown,
    BoolSelectDropdown,
    MultiSelectDropdown,
    SearchTextInput,
}

impl FilterKind {
    /// Python class name.
    pub fn class_name(self) -> &'static str {
        match self {
            FilterKind::MinNumberInput => "MinNumberInput",
            FilterKind::MaxNumberInput => "MaxNumberInput",
            FilterKind::IsTrueCheckbox => "IsTrueCheckbox",
            FilterKind::IsFalseCheckbox => "IsFalseCheckbox",
            FilterKind::IsNullCheckbox => "IsNullCheckbox",
            FilterKind::IsNotNullCheckbox => "IsNotNullCheckbox",
            FilterKind::IsTruthyCheckbox => "IsTruthyCheckbox",
            FilterKind::IsFalsyCheckbox => "IsFalsyCheckbox",
            FilterKind::SingleSelectDropdown => "SingleSelectDropdown",
            FilterKind::BoolSelectDropdown => "BoolSelectDropdown",
            FilterKind::MultiSelectDropdown => "MultiSelectDropdown",
            FilterKind::SearchTextInput => "SearchTextInput",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Filter {
    pub kind: FilterKind,
    pub field: String,
    pub label: Option<String>,
    pub id: String,
    pub options: Vec<Value>,
    pub case_insensitive: bool,
    pub invert_filter: bool,
}

/// Python truthiness of a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `isinstance(v, (int, float))` — `bool` counts, as in Python.
fn numeric(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as u8 as f64),
        _ => None,
    }
}

impl Filter {
    fn new(kind: FilterKind, field: &str) -> Filter {
        Filter {
            kind,
            field: field.to_string(),
            label: None,
            id: format!("{field}_{}", snakecase(kind.class_name())),
            options: vec![],
            case_insensitive: true,
            invert_filter: false,
        }
    }

    pub fn label(mut self, l: impl Into<String>) -> Self {
        self.label = Some(l.into());
        self
    }

    pub fn min_number_input(field: &str) -> Self {
        Self::new(FilterKind::MinNumberInput, field)
    }
    pub fn max_number_input(field: &str) -> Self {
        Self::new(FilterKind::MaxNumberInput, field)
    }
    pub fn is_true_checkbox(field: &str) -> Self {
        Self::new(FilterKind::IsTrueCheckbox, field)
    }
    pub fn is_false_checkbox(field: &str) -> Self {
        Self::new(FilterKind::IsFalseCheckbox, field)
    }
    pub fn is_null_checkbox(field: &str) -> Self {
        Self::new(FilterKind::IsNullCheckbox, field)
    }
    pub fn is_not_null_checkbox(field: &str) -> Self {
        Self::new(FilterKind::IsNotNullCheckbox, field)
    }
    pub fn is_truthy_checkbox(field: &str) -> Self {
        Self::new(FilterKind::IsTruthyCheckbox, field)
    }
    pub fn is_falsy_checkbox(field: &str) -> Self {
        Self::new(FilterKind::IsFalsyCheckbox, field)
    }
    pub fn search_text_input(field: &str) -> Self {
        Self::new(FilterKind::SearchTextInput, field)
    }

    /// `options`: `[{"value": "...", "label": "..."}, ...]` — every value unique, both strings.
    pub fn single_select_dropdown(field: &str, options: Vec<Value>) -> Result<Self, String> {
        Self::dropdown(FilterKind::SingleSelectDropdown, field, options)
    }
    pub fn multi_select_dropdown(field: &str, options: Vec<Value>) -> Result<Self, String> {
        Self::dropdown(FilterKind::MultiSelectDropdown, field, options)
    }
    fn dropdown(kind: FilterKind, field: &str, options: Vec<Value>) -> Result<Self, String> {
        validate_options(&options)?;
        let mut f = Self::new(kind, field);
        f.options = options;
        Ok(f)
    }
    pub fn bool_select_dropdown(field: &str, prioritize_no: bool, invert_filter: bool) -> Self {
        let mut f = Self::new(FilterKind::BoolSelectDropdown, field);
        f.options = if prioritize_no {
            vec![
                json!({"value": "no", "label": "No"}),
                json!({"value": "yes", "label": "Yes"}),
            ]
        } else {
            vec![
                json!({"value": "yes", "label": "Yes"}),
                json!({"value": "no", "label": "No"}),
            ]
        };
        f.invert_filter = invert_filter;
        f
    }
    pub fn case_insensitive(mut self, yes: bool) -> Self {
        self.case_insensitive = yes;
        self
    }

    fn default_label(&self) -> String {
        let t = titlecase(&self.field);
        match self.kind {
            FilterKind::MinNumberInput => format!("Min {t}"),
            FilterKind::MaxNumberInput => format!("Max {t}"),
            FilterKind::IsTrueCheckbox
            | FilterKind::IsNotNullCheckbox
            | FilterKind::IsTruthyCheckbox
            | FilterKind::BoolSelectDropdown => format!("Has {t}"),
            FilterKind::IsFalseCheckbox
            | FilterKind::IsNullCheckbox
            | FilterKind::IsFalsyCheckbox => format!("Does Not Have {t}"),
            FilterKind::SingleSelectDropdown => format!("{t} Is"),
            FilterKind::MultiSelectDropdown => format!("{t} Is One Of"),
            FilterKind::SearchTextInput => format!("Search {t}"),
        }
    }

    /// Python: `to_json()`.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("type".into(), json!(self.kind.class_name()));
        m.insert(
            "label".into(),
            json!(self.label.clone().unwrap_or_else(|| self.default_label())),
        );
        if matches!(
            self.kind,
            FilterKind::SingleSelectDropdown
                | FilterKind::BoolSelectDropdown
                | FilterKind::MultiSelectDropdown
        ) {
            m.insert("options".into(), Value::Array(self.options.clone()));
        }
        Value::Object(m)
    }

    fn should_filter(&self, v: Option<&Value>) -> bool {
        let Some(v) = v else { return false };
        match self.kind {
            FilterKind::MinNumberInput | FilterKind::MaxNumberInput => numeric(v).is_some(),
            FilterKind::IsTrueCheckbox
            | FilterKind::IsFalseCheckbox
            | FilterKind::IsNullCheckbox
            | FilterKind::IsNotNullCheckbox
            | FilterKind::IsTruthyCheckbox
            | FilterKind::IsFalsyCheckbox => *v == Value::Bool(true),
            FilterKind::SingleSelectDropdown
            | FilterKind::BoolSelectDropdown
            | FilterKind::SearchTextInput => v.as_str().is_some_and(|s| !s.trim().is_empty()),
            FilterKind::MultiSelectDropdown => !v.is_null(),
        }
    }

    fn map_value(&self, v: &Value) -> ApiResult<Value> {
        Ok(match self.kind {
            FilterKind::SingleSelectDropdown => match v.as_str() {
                Some(s) if self.case_insensitive => json!(s.to_lowercase()),
                _ => v.clone(),
            },
            FilterKind::MultiSelectDropdown => {
                let Some(items) = v.as_array() else {
                    return Err(ApiError::msg(
                        "filter_value must be a set, list, or tuple for MultiSelectDropdown",
                    ));
                };
                if !items.is_empty() && !items.iter().all(Value::is_string) {
                    return Err(ApiError::msg("filter_value must only contain strings"));
                }
                let set: HashSet<String> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| {
                        if self.case_insensitive {
                            s.to_lowercase()
                        } else {
                            s.to_string()
                        }
                    })
                    .collect();
                Value::Array(set.into_iter().map(Value::String).collect())
            }
            FilterKind::SearchTextInput => json!(v.as_str().unwrap_or("").trim().to_lowercase()),
            _ => v.clone(),
        })
    }

    fn matches(&self, filter: &Value, data: &Value) -> bool {
        let fold = |s: &str| {
            if self.case_insensitive {
                s.to_lowercase()
            } else {
                s.to_string()
            }
        };
        match self.kind {
            FilterKind::MinNumberInput => numeric(data)
                .zip(numeric(filter))
                .is_some_and(|(d, f)| d >= f),
            FilterKind::MaxNumberInput => numeric(data)
                .zip(numeric(filter))
                .is_some_and(|(d, f)| d <= f),
            FilterKind::IsTrueCheckbox => *data == Value::Bool(true),
            FilterKind::IsFalseCheckbox => *data == Value::Bool(false),
            FilterKind::IsNullCheckbox => data.is_null(),
            FilterKind::IsNotNullCheckbox => !data.is_null(),
            FilterKind::IsTruthyCheckbox => truthy(data),
            FilterKind::IsFalsyCheckbox => !truthy(data),
            FilterKind::SingleSelectDropdown => {
                let want = filter.as_str().unwrap_or("");
                match data {
                    Value::String(s) => fold(s) == want,
                    Value::Array(a) => a.iter().filter_map(Value::as_str).any(|s| fold(s) == want),
                    _ => false,
                }
            }
            FilterKind::BoolSelectDropdown => {
                let (yes, no) = (
                    filter.as_str() == Some("yes"),
                    filter.as_str() == Some("no"),
                );
                if self.invert_filter {
                    (yes && !truthy(data)) || (no && truthy(data))
                } else {
                    (yes && truthy(data)) || (no && !truthy(data))
                }
            }
            FilterKind::MultiSelectDropdown => {
                let set: HashSet<&str> = filter
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                match data {
                    Value::String(s) => set.contains(fold(s).as_str()),
                    Value::Array(a) => a
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|s| set.contains(fold(s).as_str())),
                    _ => false,
                }
            }
            FilterKind::SearchTextInput => data
                .as_str()
                .is_some_and(|s| s.to_lowercase().contains(filter.as_str().unwrap_or(""))),
        }
    }
}

fn validate_options(options: &[Value]) -> Result<(), String> {
    for o in options {
        let (v, l) = (o.get("value"), o.get("label"));
        if v.is_none() || l.is_none() {
            return Err("Each option must have 'value' and 'label' keys.".into());
        }
        if !v.is_some_and(Value::is_string) || !l.is_some_and(Value::is_string) {
            return Err("'value' and 'label' must be of type str.".into());
        }
    }
    let mut seen = HashSet::new();
    if !options
        .iter()
        .all(|o| seen.insert(o["value"].as_str().unwrap_or("").to_string()))
    {
        return Err("'value' must be unique for each option.".into());
    }
    Ok(())
}

/// Python: `apply_filters(data_records, filters_data, available_filters)`.
pub fn apply_filters(
    records: Vec<Value>,
    filters_data: Option<&Value>,
    available: &[Filter],
) -> ApiResult<Vec<Value>> {
    let Some(Value::Object(fd)) =
        filters_data.filter(|f| f.as_object().is_some_and(|o| !o.is_empty()))
    else {
        return Ok(records);
    };
    let mut applicable: Vec<(&Filter, Value)> = Vec::new();
    for f in available {
        if f.should_filter(fd.get(&f.id)) {
            applicable.push((f, f.map_value(&fd[&f.id])?));
        }
    }
    let mut out = Vec::new();
    for record in records {
        let mut ok = true;
        for (f, fv) in &applicable {
            let Some(dv) = record.get(&f.field) else {
                let mut rep = py_json_dumps_indent(&record, 4);
                if rep.chars().count() >= 1003 {
                    rep = rep.chars().take(1000).collect::<String>() + "...";
                }
                return Err(ApiError::msg(format!(
                    "Filter field {} not found in data record: {rep}.",
                    f.field
                )));
            };
            if !f.matches(fv, dv) {
                ok = false;
                break;
            }
        }
        if ok {
            out.push(record);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recs() -> Vec<Value> {
        vec![
            json!({"name": "Alpha", "price": 3, "ok": true, "tags": ["X", "y"], "n": null}),
            json!({"name": "beta", "price": 7.5, "ok": false, "tags": [], "n": 1}),
            json!({"name": "ALPHABET", "price": "x", "ok": null, "tags": "Y", "n": 0}),
        ]
    }
    fn names(v: Vec<Value>) -> Vec<String> {
        v.iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn ids_labels_and_json() {
        let f = Filter::min_number_input("price");
        assert_eq!(f.id, "price_min_number_input");
        assert_eq!(
            f.to_json(),
            json!({"id": "price_min_number_input", "type": "MinNumberInput", "label": "Min Price"})
        );
        let b = Filter::bool_select_dropdown("ok", true, false);
        assert_eq!(b.to_json()["options"][0]["value"], "no");
        assert!(Filter::single_select_dropdown(
            "a",
            vec![
                json!({"value": "x", "label": "X"}),
                json!({"value": "x", "label": "Y"})
            ]
        )
        .is_err());
    }

    #[test]
    fn numeric_text_and_checkbox_filters() {
        let fs = vec![
            Filter::min_number_input("price"),
            Filter::search_text_input("name"),
            Filter::is_true_checkbox("ok"),
            Filter::is_null_checkbox("n"),
            Filter::is_falsy_checkbox("n"),
        ];
        let run = |f: Value| names(apply_filters(recs(), Some(&f), &fs).unwrap());
        assert_eq!(
            run(json!({"price_min_number_input": 5})),
            vec!["beta"],
            "non-numeric data fails a numeric filter"
        );
        assert_eq!(
            run(json!({"name_search_text_input": "  ALPHA "})),
            vec!["Alpha", "ALPHABET"]
        );
        assert_eq!(run(json!({"ok_is_true_checkbox": true})), vec!["Alpha"]);
        assert_eq!(
            run(json!({"ok_is_true_checkbox": false})),
            vec!["Alpha", "beta", "ALPHABET"],
            "an unchecked box does not filter"
        );
        assert_eq!(run(json!({"n_is_null_checkbox": true})), vec!["Alpha"]);
        assert_eq!(
            run(json!({"n_is_falsy_checkbox": true})),
            vec!["Alpha", "ALPHABET"]
        );
        assert_eq!(
            run(json!({"name_search_text_input": "   "})),
            vec!["Alpha", "beta", "ALPHABET"],
            "blank search is ignored"
        );
    }

    #[test]
    fn dropdowns() {
        let opts = vec![
            json!({"value": "x", "label": "X"}),
            json!({"value": "y", "label": "Y"}),
        ];
        let fs = vec![
            Filter::multi_select_dropdown("tags", opts.clone()).unwrap(),
            Filter::bool_select_dropdown("ok", false, false),
        ];
        let run = |f: Value| apply_filters(recs(), Some(&f), &fs).map(names);
        assert_eq!(
            run(json!({"tags_multi_select_dropdown": ["x"]})).unwrap(),
            vec!["Alpha"]
        );
        assert_eq!(
            run(json!({"tags_multi_select_dropdown": ["Y"]})).unwrap(),
            vec!["Alpha", "ALPHABET"],
            "list or plain string, case-insensitive"
        );
        assert!(run(json!({"tags_multi_select_dropdown": "x"})).is_err());
        assert!(run(json!({"tags_multi_select_dropdown": [1]})).is_err());
        assert_eq!(
            run(json!({"ok_bool_select_dropdown": "no"})).unwrap(),
            vec!["beta", "ALPHABET"]
        );
        let missing = apply_filters(
            vec![json!({"a": 1})],
            Some(&json!({"price_min_number_input": 1})),
            &[Filter::min_number_input("price")],
        )
        .unwrap_err();
        assert!(missing.body["message"]
            .as_str()
            .unwrap()
            .starts_with("Filter field price not found in data record: {\n    \"a\": 1\n}."));
    }
}
