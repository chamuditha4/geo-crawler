//! Python: `botasaurus_server` — a task queue + REST API (the one the Botasaurus UI and the `botasaurus_api` client use).
//!
//! `cargo run -p geocrawler --example server`, then:
//!   curl -s localhost:8000/api/tasks/create-task-sync -H 'Content-Type: application/json' \
//!        -d '{"data": {"queries": ["rust", "scraping"]}}'
//!
//! Input validation uses the `botasaurus-controls` npm package when Node.js and the package are available
//! (`npm i botasaurus-controls`); otherwise the data is accepted as submitted and a warning is printed.

use geocrawler::prelude::*;
use geocrawler::server::{Filter, ScraperSpec, Server, Sort};

async fn headline(data: Value) -> Result<Value> {
    let q = data["q"].as_str().unwrap_or("").to_string();
    Ok(json!((1..=3)
        .map(|i| json!({"title": format!("{q} #{i}"), "rank": i}))
        .collect::<Vec<_>>()))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let spec = ScraperSpec::from_task("headline", Task::named("headline", headline))
        .input_js(
            "function getInput(controls) { controls.listOfTexts('queries', { isRequired: true }) }",
        )
        .create_all_task(true)
        .split_task(|d| {
            d["queries"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|q| json!({"q": q}))
                .collect()
        })
        .get_task_name(|d| format!("Search {}", d["q"].as_str().unwrap_or("")))
        .filters(vec![Filter::min_number_input("rank")])
        .sorts(vec![Sort::numeric_descending("rank").default()]);
    Server::new()
        .add_scraper(spec)
        .map_err(anyhow::Error::msg)?
        .set_rate_limit(1, 30, 30)
        .serve("127.0.0.1:8000")
        .await
        .map_err(anyhow::Error::msg)?;
    Ok(())
}
