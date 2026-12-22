//! Sitemap parsing helpers against the REAL `sitemap_parser_utils.py` (tests/fixtures/gen/gen_sitemap.py).
use gc_request::sitemap::*;
use serde_json::{json, Value};

fn golden() -> Value {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/sitemap_golden.json");
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

#[test]
fn xml_parsing_matches_lxml_xml() {
    let g = golden();
    let mut bad = vec![];
    for (name, c) in g["xml"].as_object().unwrap() {
        let content = c["content"].as_str().unwrap();
        let (links, sitemaps) = split_into_links_and_sitemaps(content);
        let want = c["split"].as_array().unwrap();
        if json!(links) != want[0] || json!(sitemaps) != want[1] {
            bad.push(format!(
                "{name}: python {} / rust {:?}",
                c["split"],
                (&links, &sitemaps)
            ));
        }
        if json!(extract_sitemaps(content)) != c["sitemaps"] {
            bad.push(format!(
                "{name}: extract_sitemaps python {} rust {:?}",
                c["sitemaps"],
                extract_sitemaps(content)
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn robots_clean_url_paths_and_fix_bad_match_python() {
    let g = golden();
    for (name, r) in g["robots"].as_object().unwrap() {
        assert_eq!(
            json!(parse_sitemaps_from_robots_txt(
                "https://a.com/",
                r["content"].as_str().unwrap()
            )),
            r["result"],
            "robots {name}"
        );
    }
    for (url, want) in g["clean_url"].as_object().unwrap() {
        let got = clean_url("https://a.com/", url).map_or(Value::Bool(false), Value::from);
        assert_eq!(&got, want, "clean_url({url:?})");
    }
    for (url, w) in g["paths"].as_object().unwrap() {
        assert_eq!(
            is_empty_path(url),
            w["is_empty_path"].as_bool().unwrap(),
            "is_empty_path({url})"
        );
        assert_eq!(
            clean_robots_txt_url(url),
            w["robots"].as_str().unwrap(),
            "robots url of {url}"
        );
        assert_eq!(
            clean_sitemap_url(url),
            w["sitemap"].as_str().unwrap(),
            "sitemap url of {url}"
        );
    }
    for (input, want) in g["fix_bad"].as_object().unwrap() {
        let s: Value = serde_json::from_str(input).unwrap();
        match s.as_str() {
            Some(text) => assert_eq!(
                fix_bad_sitemap_response(text),
                want.as_str().unwrap(),
                "fix_bad({input})"
            ),
            None => assert!(want.is_null()),
        }
    }
}

#[test]
fn gunzip_matches_python_including_bom() {
    let g = golden();
    let hex = g["gunzip"]["hex"].as_str().unwrap();
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    assert_eq!(
        gunzip(&bytes).unwrap(),
        g["gunzip"]["out"].as_str().unwrap()
    );
    assert!(gunzip(b"").is_err());
    assert!(gunzip(b"not gzip").is_err());
}
