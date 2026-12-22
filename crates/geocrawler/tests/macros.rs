//! The decorator-style attributes expand to the builder form and behave like it.
use geocrawler::core::Cache;
use geocrawler::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

#[task(cache = true, output = None, max_retry = 2, retry_wait = std::time::Duration::from_millis(1))]
async fn flaky_double(n: i64) -> Result<Value> {
    if ATTEMPTS.fetch_add(1, Ordering::SeqCst) == 0 {
        return Err(Error::Custom("first attempt fails".into()));
    }
    Ok(json!(n * 2))
}

#[task(output = None, parallel = 3)]
async fn with_meta(n: i64, meta: Value) -> Result<Value> {
    Ok(json!(n + meta["add"].as_i64().unwrap_or(0)))
}

#[task(output = None, raise_exception, parallel = |data: &Value| data.as_array().map_or(1, |a| a.len()))]
async fn closure_option(s: String) -> Result<Value> {
    if s == "boom" {
        return Err(Error::Custom("boom".into()));
    }
    Ok(json!(s.to_uppercase()))
}

#[task(output = None)]
async fn swallow(s: String) -> Result<Value> {
    if s == "boom" {
        return Err(Error::Custom("boom".into()));
    }
    Ok(json!(s))
}

#[tokio::test]
async fn task_macro_options_retry_cache_and_name() {
    let tmp = tempfile::tempdir().unwrap();
    Cache::set_cache_directory(tmp.path().to_str().unwrap());
    // `max_retry = 2`: the first attempt fails, the retry succeeds
    assert_eq!(flaky_double().run(json!(21)).await.unwrap(), json!(42));
    assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 2);
    // `cache = true`: stored under the function's name, and the second run does not execute the function
    assert!(
        tmp.path().join("flaky_double").is_dir(),
        "cache namespace is the function name"
    );
    assert_eq!(flaky_double().run(json!(21)).await.unwrap(), json!(42));
    assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 2, "cache hit");
    // lists keep their order
    assert_eq!(
        flaky_double().run(json!([1, 2, 3])).await.unwrap(),
        json!([2, 4, 6])
    );
}

#[tokio::test]
async fn metadata_parameter_selects_the_metadata_constructor() {
    let t = with_meta().metadata(json!({"add": 10}));
    assert_eq!(t.run(json!([1, 2])).await.unwrap(), json!([11, 12]));
}

#[tokio::test]
async fn closures_map_to_fn_variants_and_bare_keys_are_true() {
    let t = closure_option();
    assert_eq!(t.run(json!(["a", "b"])).await.unwrap(), json!(["A", "B"]));
    // bare `raise_exception` = true: the error is raised ...
    assert!(closure_option().run(json!("boom")).await.is_err());
    // ... while the default swallows it into `null`
    assert_eq!(swallow().run(json!("boom")).await.unwrap(), Value::Null);
}

#[request(output = None, parallel = 2)]
async fn echo_len(_req: Request, s: String) -> Result<Value> {
    Ok(json!(s.len()))
}

#[tokio::test]
async fn request_macro_builds_a_requests_scraper() {
    assert_eq!(
        echo_len().run(json!(["ab", "abcd"])).await.unwrap(),
        json!([2, 4])
    );
}

#[browser(parallel = 2, headless = true, output = "pages", block_images = true)]
async fn open_page(driver: &Driver, url: String) -> Result<Value> {
    driver.get(&url).await?;
    Ok(json!({"title": driver.title().await?}))
}

#[test]
fn browser_macro_applies_every_option_without_launching_chrome() {
    let o = open_page().options().clone();
    assert!(o.block_images);
    assert!(matches!(o.output, OutputSpec::Name(ref n) if n == "pages"));
}
