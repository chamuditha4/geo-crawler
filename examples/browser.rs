//! Python equivalent (botasaurus README):
//! ```python
//! @browser(parallel=2, block_images=True, max_retry=3, cache=True)
//! def scrape_heading_task(driver: Driver, data):
//!     driver.get(data)
//!     return {"url": data, "title": driver.title}
//! scrape_heading_task(["https://www.omkar.cloud/", "https://example.com/"])
//! ```
use geocrawler::prelude::*;

async fn scrape_heading_task(driver: &Driver, url: String) -> Result<Value> {
    driver.get(&url).await?;
    Ok(json!({ "url": url, "title": driver.title().await? }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let scraper = Browser::scraper(scrape_heading_task).configure(|o| {
        o.parallel(2)
            .block_images(true)
            .max_retry(3)
            .cache(true)
            .headless(true)
    });
    let results = scraper
        .run(vec!["https://example.com/", "https://example.org/"])
        .await?;
    println!("{results}");
    scraper.close().await;
    Ok(())
}
