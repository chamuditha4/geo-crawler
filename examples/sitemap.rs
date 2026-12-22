//! Python equivalent:
//! ```python
//! from botasaurus.sitemap import Sitemap, Filters, Extractors
//! urls = Sitemap("https://www.sitemaps.org/").sort().links()
//! ```
//! Usage: `cargo run --example sitemap -- https://www.sitemaps.org/`
use gc_request::sitemap::Sitemap;
use gc_utils::links::Filters;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let site = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "https://www.sitemaps.org/".into());
    let sm = Sitemap::new([site.as_str()]).await?;
    println!("sitemaps found via robots.txt: {:?}", sm.sitemap_urls());
    let all = sm.links().await?;
    println!(
        "{} URLs in total; first 3: {:?}",
        all.len(),
        &all[..all.len().min(3)]
    );
    let nested = sm.sitemaps().await?;
    println!("{} sitemap files crawled", nested.len());
    let docs = sm
        .filter([Filters::has_at_least_2_segments()])
        .sort()
        .links()
        .await?;
    println!("{} URLs with 2+ path segments", docs.len());
    Ok(())
}
