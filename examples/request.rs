//! Python equivalent:
//! ```python
//! @request(parallel=10, max_retry=3, cache=True)
//! def scrape_title(request: Request, url):
//!     html = request.get(url).text
//!     return {"url": url, "title": soupify(html).select_one("title").text}
//! scrape_title(["https://example.com/", "https://example.org/"])
//! ```
use geocrawler::prelude::*;

async fn scrape_title(req: Request, url: String) -> Result<Value> {
    let page = req.get(&url).send().await?;
    page.raise_for_status()?;
    let title = page.soup().select_one("title")?.map(|t| t.text_trimmed());
    Ok(json!({ "url": url, "status": page.status_code, "title": title }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let scraper = Requests::scraper(scrape_title)
        .parallel(10)
        .max_retry(3)
        .cache(true);
    let results = scraper
        .run(vec!["https://example.com/", "https://example.org/"])
        .await?;
    println!("{results}");
    Ok(())
}
