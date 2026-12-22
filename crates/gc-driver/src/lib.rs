//! Chrome launcher and Driver (Phase 2): navigation, selectors, click/type, JS, cookies,
//! screenshots and reliable shutdown. Python: `botasaurus_driver`.

pub mod cloudflare;
pub mod config;
pub mod driver;
pub mod driver_ext;
pub mod element;
pub mod hints;
pub mod http;
pub mod human;
pub mod human_api;
pub mod interception;
pub mod launch;
pub mod page_requests;
pub mod paths;
pub mod profile;
pub mod scope;
pub mod storage;
pub mod tab;

pub use cloudflare::{CloudflareMode, CloudflareTimings, Opponent};
pub use config::{DriverConfig, UserAgent, WindowSize};
pub use driver::{Driver, Wait};
pub use element::{Element, Rect, SelectBy};
pub use human::{HumanProfile, IdleStyle, ScrollStyle, TypingStyle};
pub use interception::{DriverResponse, Responses};
pub use page_requests::{PageRequests, PageResponse, RequestOpts};
pub use profile::{Profile, Profiles};
pub use scope::Scope;
pub use storage::PageLocalStorage;
pub use tab::Tab;
