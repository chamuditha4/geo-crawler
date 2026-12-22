//! `Links` filters / extractors / pipelines against the REAL Python `links.py` (tests/fixtures/gen/gen_links.py).
use gc_utils::links::{Extractor, Extractors as E, Filter, Filters as F, Pipeline};
use serde_json::Value;

fn golden() -> Value {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/links_golden.json");
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

fn filter(name: &str) -> Filter {
    match name {
        "has_exactly_1_segment" => F::has_exactly_1_segment(),
        "has_exactly_2_segments" => F::has_exactly_2_segments(),
        "has_exactly_3_segments" => F::has_exactly_3_segments(),
        "has_exactly_n_segments(0)" => F::has_exactly_n_segments(0),
        "has_exactly_n_segments(4)" => F::has_exactly_n_segments(4),
        "has_at_least_1_segment" => F::has_at_least_1_segment(),
        "has_at_least_2_segments" => F::has_at_least_2_segments(),
        "has_at_least_3_segments" => F::has_at_least_3_segments(),
        "has_at_most_1_segment" => F::has_at_most_1_segment(),
        "has_at_most_2_segments" => F::has_at_most_2_segments(),
        "has_at_most_3_segments" => F::has_at_most_3_segments(),
        "first_segment_equals(blog)" => F::first_segment_equals("blog"),
        "first_segment_equals([blog,shop])" => F::first_segment_equals(["blog", "shop"]),
        "second_segment_equals(post-1)" => F::second_segment_equals("post-1"),
        "third_segment_equals([05,x])" => F::third_segment_equals(["05", "x"]),
        "nth_segment_equals(1,[2024,item])" => F::nth_segment_equals(1, ["2024", "item"]),
        "nth_segment_equals(9,x)" => F::nth_segment_equals(9, "x"),
        "last_segment_equals(post-1)" => F::last_segment_equals("post-1"),
        "last_segment_equals([a,b])" => F::last_segment_equals(["a", "b"]),
        "first_segment_not_equals(blog)" => F::first_segment_not_equals("blog"),
        "second_segment_not_equals([post-1])" => F::second_segment_not_equals(["post-1"]),
        "third_segment_not_equals(x)" => F::third_segment_not_equals("x"),
        "nth_segment_not_equals(7,x)" => F::nth_segment_not_equals(7, "x"),
        "last_segment_not_equals(post-1)" => F::last_segment_not_equals("post-1"),
        "last_segment_not_equals([blog,shop])" => F::last_segment_not_equals(["blog", "shop"]),
        "any_segment_equals(item)" => F::any_segment_equals("item"),
        "any_segment_equals([v1,2024])" => F::any_segment_equals(["v1", "2024"]),
        "domain_equals(a.com)" => F::domain_equals("a.com"),
        "domain_equals([a.com,b.org])" => F::domain_equals(["a.com", "b.org"]),
        "domain_not_equals(a.com)" => F::domain_not_equals("a.com"),
        "domain_not_equals([a.com:8080])" => F::domain_not_equals(["a.com:8080"]),
        other => panic!("golden filter {other} not ported"),
    }
}

fn extractor(name: &str) -> Extractor {
    match name {
        "extract_first_segment" => E::extract_first_segment(),
        "extract_second_segment" => E::extract_second_segment(),
        "extract_third_segment" => E::extract_third_segment(),
        "extract_nth_segment(5)" => E::extract_nth_segment(5),
        "extract_last_segment" => E::extract_last_segment(),
        "extract_link_upto_first_segment" => E::extract_link_upto_first_segment(),
        "extract_link_upto_second_segment" => E::extract_link_upto_second_segment(),
        "extract_link_upto_third_segment" => E::extract_link_upto_third_segment(),
        "extract_link_upto_nth_segment(0)" => E::extract_link_upto_nth_segment(0),
        other => panic!("golden extractor {other} not ported"),
    }
}

#[test]
fn every_filter_matches_python_on_every_url() {
    let g = golden();
    let urls: Vec<&str> = g["urls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u.as_str().unwrap())
        .collect();
    let mut bad = vec![];
    for (name, expected) in g["filters"].as_object().unwrap() {
        let f = filter(name);
        for (u, want) in urls.iter().zip(expected.as_array().unwrap()) {
            if f.apply(u) != want.as_bool().unwrap() {
                bad.push(format!("{name}({u}): python {want}, rust {}", f.apply(u)));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} mismatches:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

#[test]
fn every_extractor_matches_python_on_every_url() {
    let g = golden();
    let urls: Vec<&str> = g["urls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u.as_str().unwrap())
        .collect();
    let mut bad = vec![];
    for (name, expected) in g["extractors"].as_object().unwrap() {
        let e = extractor(name);
        for (u, want) in urls.iter().zip(expected.as_array().unwrap()) {
            let got = e.apply(u).map(Value::from).unwrap_or(Value::Null);
            if &got != want {
                bad.push(format!("{name}({u}): python {want}, rust {got}"));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} mismatches:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

#[test]
fn pipelines_match_python() {
    let g = golden();
    let urls: Vec<String> = g["urls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u.as_str().unwrap().to_string())
        .collect();
    for p in g["pipelines"].as_array().unwrap() {
        let pl = Pipeline {
            filters: p["filters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| filter(f.as_str().unwrap()))
                .collect(),
            extractors: p["extractors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| extractor(e.as_str().unwrap()))
                .collect(),
            sort_links: p["sort"].as_bool().unwrap(),
            randomize_links: false,
        };
        let got: Vec<Value> = pl
            .apply(&urls)
            .into_iter()
            .map(|u| u.map_or(Value::Null, Value::from))
            .collect();
        assert_eq!(
            Value::Array(got),
            p["result"],
            "pipeline {} -> {}",
            p["filters"],
            p["extractors"]
        );
    }
}
