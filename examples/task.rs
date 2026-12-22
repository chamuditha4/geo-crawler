//! Python equivalent:
//! ```python
//! @task(cache=True)
//! def scrape_data(data): return {"value": data * 2, "label": "é"}
//! scrape_data([1, 2, 3])
//! ```
use geocrawler::prelude::*;

async fn scrape_data(data: i64) -> Result<Value> {
    Ok(json!({ "value": data * 2, "label": "é" }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let task = Task::scraper(scrape_data).cache(true).parallel(2);
    let results = task.run(vec![1, 2, 3]).await?;
    println!("{results}");
    Ok(())
}
