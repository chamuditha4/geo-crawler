//! Result sorts. Python: `botasaurus_server/sorts.py` (same class names, ids `"{field}_{snake_class_name}"`, labels, key
//! functions — including that ints sort before floats/strings and that `None` always goes last).

use crate::casefy::{snakecase, titlecase};
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use serde_json::{json, Value};
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKind {
    NumericAscending,
    NumericDescending,
    TrueFirst,
    FalseFirst,
    TruthyFirst,
    FalsyFirst,
    NullsFirst,
    NullsLast,
    NewestDateFirst,
    OldestDateFirst,
    AlphabeticAscending,
    AlphabeticDescending,
    /// `Sort(label, sorts=[...])` — also the reserved `no_sort`.
    Composite,
}

impl SortKind {
    pub fn class_name(self) -> &'static str {
        match self {
            SortKind::NumericAscending => "NumericAscendingSort",
            SortKind::NumericDescending => "NumericDescendingSort",
            SortKind::TrueFirst => "TrueFirstSort",
            SortKind::FalseFirst => "FalseFirstSort",
            SortKind::TruthyFirst => "TruthyFirstSort",
            SortKind::FalsyFirst => "FalsyFirstSort",
            SortKind::NullsFirst => "NullsFirstSort",
            SortKind::NullsLast => "NullsLastSort",
            SortKind::NewestDateFirst => "NewestDateFirstSort",
            SortKind::OldestDateFirst => "OldestDateFirstSort",
            SortKind::AlphabeticAscending => "AlphabeticAscendingSort",
            SortKind::AlphabeticDescending => "AlphabeticDescendingSort",
            SortKind::Composite => "Sort",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Sort {
    pub kind: SortKind,
    pub field: Option<String>,
    pub label: Option<String>,
    pub id: String,
    pub is_default: bool,
    pub date_format: Option<String>,
    pub sorts: Vec<Sort>,
}

impl Sort {
    fn new(kind: SortKind, field: &str) -> Sort {
        Sort {
            kind,
            field: Some(field.to_string()),
            label: None,
            id: format!("{field}_{}", snakecase(kind.class_name())),
            is_default: false,
            date_format: None,
            sorts: vec![],
        }
    }
    pub fn label(mut self, l: impl Into<String>) -> Self {
        self.label = Some(l.into());
        self
    }
    pub fn default(mut self) -> Self {
        self.is_default = true;
        self
    }
    pub fn numeric_ascending(field: &str) -> Self {
        Self::new(SortKind::NumericAscending, field)
    }
    pub fn numeric_descending(field: &str) -> Self {
        Self::new(SortKind::NumericDescending, field)
    }
    pub fn true_first(field: &str) -> Self {
        Self::new(SortKind::TrueFirst, field)
    }
    pub fn false_first(field: &str) -> Self {
        Self::new(SortKind::FalseFirst, field)
    }
    pub fn truthy_first(field: &str) -> Self {
        Self::new(SortKind::TruthyFirst, field)
    }
    pub fn falsy_first(field: &str) -> Self {
        Self::new(SortKind::FalsyFirst, field)
    }
    pub fn nulls_first(field: &str) -> Self {
        Self::new(SortKind::NullsFirst, field)
    }
    pub fn nulls_last(field: &str) -> Self {
        Self::new(SortKind::NullsLast, field)
    }
    pub fn alphabetic_ascending(field: &str) -> Self {
        Self::new(SortKind::AlphabeticAscending, field)
    }
    pub fn alphabetic_descending(field: &str) -> Self {
        Self::new(SortKind::AlphabeticDescending, field)
    }
    /// `date_format`: a `strptime`-style format; `None` = ISO 8601.
    pub fn newest_date_first(field: &str, date_format: Option<&str>) -> Self {
        let mut s = Self::new(SortKind::NewestDateFirst, field);
        s.date_format = date_format.map(String::from);
        s
    }
    pub fn oldest_date_first(field: &str, date_format: Option<&str>) -> Self {
        let mut s = Self::new(SortKind::OldestDateFirst, field);
        s.date_format = date_format.map(String::from);
        s
    }
    /// Python: `Sort(label, sorts=[...])`.
    pub fn composite(label: &str, sorts: Vec<Sort>) -> Self {
        Sort {
            kind: SortKind::Composite,
            field: None,
            label: Some(label.to_string()),
            id: format!("{}_sort", snakecase(label)),
            is_default: false,
            date_format: None,
            sorts,
        }
    }

    fn default_label(&self) -> String {
        let t = titlecase(self.field.as_deref().unwrap_or(""));
        match self.kind {
            SortKind::NumericAscending => format!("{t} -- Low to High"),
            SortKind::NumericDescending => format!("{t} -- High to Low"),
            SortKind::TrueFirst | SortKind::TruthyFirst | SortKind::NullsLast => {
                format!("Results With {t} First")
            }
            SortKind::FalseFirst | SortKind::FalsyFirst | SortKind::NullsFirst => {
                format!("Results Without {t} First")
            }
            SortKind::NewestDateFirst => format!("{t} -- Newest First"),
            SortKind::OldestDateFirst => format!("{t} -- Oldest First"),
            SortKind::AlphabeticAscending => format!("{t} -- A to Z"),
            SortKind::AlphabeticDescending => format!("{t} -- Z to A"),
            SortKind::Composite => self.label.clone().unwrap_or_default(),
        }
    }

    /// Python: `to_json()`.
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "label": self.label.clone().unwrap_or_else(|| self.default_label())})
    }

    /// Stable in-place sort (Python `list.sort`).
    pub fn apply_in_place(&self, data: &mut [Value]) {
        let field = self.field.as_deref().unwrap_or("");
        let get = |v: &Value| v.get(field).cloned().unwrap_or(Value::Null);
        match self.kind {
            SortKind::Composite => {
                for s in &self.sorts {
                    s.apply_in_place(data);
                }
            }
            SortKind::NumericAscending | SortKind::AlphabeticAscending => {
                data.sort_by(|a, b| cmp_value_asc(&get(a), &get(b)))
            }
            SortKind::NumericDescending | SortKind::AlphabeticDescending => {
                data.sort_by(|a, b| cmp_value_desc(&get(a), &get(b)))
            }
            SortKind::TrueFirst => data.sort_by_key(|v| match get(v) {
                Value::Bool(true) => 0,
                Value::Bool(false) => 1,
                _ => 2,
            }),
            SortKind::FalseFirst => data.sort_by_key(|v| match get(v) {
                Value::Bool(false) => 0,
                Value::Bool(true) => 1,
                _ => 2,
            }),
            SortKind::TruthyFirst => data.sort_by_key(|v| !crate::filters::truthy(&get(v))),
            SortKind::FalsyFirst => data.sort_by_key(|v| crate::filters::truthy(&get(v))),
            SortKind::NullsFirst => data.sort_by_key(|v| !get(v).is_null()),
            SortKind::NullsLast => data.sort_by_key(|v| get(v).is_null()),
            SortKind::NewestDateFirst => data.sort_by(|a, b| {
                date_key(self, &get(a), false)
                    .partial_cmp(&date_key(self, &get(b), false))
                    .unwrap_or(Ordering::Equal)
            }),
            SortKind::OldestDateFirst => data.sort_by(|a, b| {
                date_key(self, &get(a), true)
                    .partial_cmp(&date_key(self, &get(b), true))
                    .unwrap_or(Ordering::Equal)
            }),
        }
    }
}

/// Python's `(group, value)` tuple key: ints (and bools) are group 1, floats/strings group 2; `None` handled by callers.
fn group(v: &Value) -> u8 {
    match v {
        Value::Number(n) if n.is_i64() || n.is_u64() => 1,
        Value::Bool(_) => 1,
        _ => 2,
    }
}

fn cmp_same_group(a: &Value, b: &Value) -> Ordering {
    let num = |v: &Value| match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(x) => Some(*x as u8 as f64),
        _ => None,
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        (Some(_), None) => Ordering::Less, // Python would raise TypeError for number vs str; numbers first
        (None, Some(_)) => Ordering::Greater,
        (None, None) => match (a.as_str(), b.as_str()) {
            (Some(x), Some(y)) => x.cmp(y),
            _ => Ordering::Equal,
        },
    }
}

fn cmp_value_asc(a: &Value, b: &Value) -> Ordering {
    // None key = (3,): after everything.
    match (a.is_null(), b.is_null()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    group(a).cmp(&group(b)).then_with(|| cmp_same_group(a, b))
}

fn cmp_value_desc(a: &Value, b: &Value) -> Ordering {
    // reverse=True with None key = (0,): the smallest key, hence last once reversed.
    match (a.is_null(), b.is_null()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    cmp_value_asc(b, a)
}

fn parse_date(s: &Sort, v: &Value) -> Option<f64> {
    let text = v.as_str()?;
    if let Some(fmt) = &s.date_format {
        if let Ok(d) = NaiveDateTime::parse_from_str(text, fmt) {
            return Some(d.and_utc().timestamp_micros() as f64 / 1e6);
        }
        return NaiveDate::parse_from_str(text, fmt)
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|d| d.and_utc().timestamp() as f64);
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(text) {
        return Some(d.timestamp_micros() as f64 / 1e6);
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(d) = NaiveDateTime::parse_from_str(text, f) {
            return Some(d.and_utc().timestamp_micros() as f64 / 1e6);
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|d| d.and_utc().timestamp() as f64)
}

/// `(0, ±timestamp)` for parseable dates, `(1,)` otherwise — encoded as a comparable pair.
fn date_key(s: &Sort, v: &Value, oldest_first: bool) -> (u8, f64) {
    match parse_date(s, v) {
        Some(t) => (0, if oldest_first { t } else { -t }),
        None => (1, 0.0),
    }
}

/// Python: `apply_sorts(data, sort_data, sort_objects)`.
pub fn apply_sorts(mut data: Vec<Value>, sort_id: Option<&str>, sorts: &[Sort]) -> Vec<Value> {
    let Some(id) = sort_id.filter(|s| !s.is_empty()) else {
        return data;
    };
    if let Some(s) = sorts.iter().find(|s| s.id == id) {
        s.apply_in_place(&mut data);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[Value]) -> Vec<i64> {
        v.iter().map(|r| r["id"].as_i64().unwrap()).collect()
    }

    #[test]
    fn ids_and_labels() {
        assert_eq!(
            Sort::numeric_ascending("price").id,
            "price_numeric_ascending_sort"
        );
        assert_eq!(
            Sort::numeric_ascending("price").to_json()["label"],
            "Price -- Low to High"
        );
        assert_eq!(Sort::composite("No Sort", vec![]).id, "no_sort_sort");
        assert_eq!(
            Sort::true_first("ok").to_json()["label"],
            "Results With Ok First"
        );
    }

    #[test]
    fn numbers_nulls_and_python_group_quirk() {
        let mut d = vec![
            json!({"id": 1, "v": 2.5}),
            json!({"id": 2, "v": null}),
            json!({"id": 3, "v": 7}),
            json!({"id": 4, "v": 1.0}),
            json!({"id": 5, "v": 3}),
        ];
        Sort::numeric_ascending("v").apply_in_place(&mut d);
        // ints (group 1) first by value, then floats (group 2), None last — as upstream's tuple keys order them
        assert_eq!(ids(&d), vec![5, 3, 4, 1, 2]);
        Sort::numeric_descending("v").apply_in_place(&mut d);
        assert_eq!(
            ids(&d),
            vec![1, 4, 3, 5, 2],
            "descending reverses the groups, None still last"
        );
    }

    #[test]
    fn strings_booleans_and_stability() {
        let mut d = vec![
            json!({"id": 1, "v": "b"}),
            json!({"id": 2, "v": "a"}),
            json!({"id": 3, "v": "a"}),
            json!({"id": 4, "v": null}),
        ];
        Sort::alphabetic_ascending("v").apply_in_place(&mut d);
        assert_eq!(ids(&d), vec![2, 3, 1, 4]);
        Sort::alphabetic_descending("v").apply_in_place(&mut d);
        assert_eq!(
            ids(&d),
            vec![1, 2, 3, 4],
            "equal keys keep their order when reversed"
        );
        let mut b = vec![
            json!({"id": 1, "v": false}),
            json!({"id": 2, "v": null}),
            json!({"id": 3, "v": true}),
        ];
        Sort::true_first("v").apply_in_place(&mut b);
        assert_eq!(ids(&b), vec![3, 1, 2]);
        Sort::nulls_first("v").apply_in_place(&mut b);
        assert_eq!(ids(&b), vec![2, 3, 1]);
    }

    #[test]
    fn dates() {
        let mut d = vec![
            json!({"id": 1, "d": "2022-01-01"}),
            json!({"id": 2, "d": "bad"}),
            json!({"id": 3, "d": "2022-03-01T10:00:00"}),
            json!({"id": 4, "d": null}),
        ];
        Sort::newest_date_first("d", None).apply_in_place(&mut d);
        assert_eq!(ids(&d), vec![3, 1, 2, 4]);
        Sort::oldest_date_first("d", None).apply_in_place(&mut d);
        assert_eq!(ids(&d), vec![1, 3, 2, 4]);
        let mut f = vec![
            json!({"id": 1, "d": "01/02/2022"}),
            json!({"id": 2, "d": "01/01/2022"}),
        ];
        Sort::oldest_date_first("d", Some("%d/%m/%Y")).apply_in_place(&mut f);
        assert_eq!(ids(&f), vec![2, 1]);
    }
}
