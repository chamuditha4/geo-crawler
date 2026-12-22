//! HTTP client that looks like a real browser on the wire (Phase 5): TLS ClientHello, HTTP/2 settings,
//! header set and order, client hints. Python: `botasaurus_requests`.

pub mod identity;
pub mod ip_utils;
pub mod profile;
pub mod request;
pub mod response;
pub mod sitemap;

pub use ip_utils::IPUtils;
pub use profile::{parse_user_agent, profile_for, BrowserKind, Os};
pub use request::{Call, Request, DEFAULT_MAX_BODY, DEFAULT_REFERER, DEFAULT_TIMEOUT};
pub use response::{extract_next_data, extract_next_page_props, parse_header_links, Response};
pub use sitemap::{Sitemap, SitemapOptions};
