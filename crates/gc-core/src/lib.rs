//! geo-crawler core: cache, error logs, output and the `@task` runner
//! (Phase 1). Browser and request runners arrive in later phases.

pub mod browser;
pub mod cache;
pub mod dyn_opt;
pub mod error_logs;
pub mod output;
pub mod par;
pub mod requests;
pub mod runner;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub mod storage_sql;
pub mod task;

pub use browser::{Browser, BrowserOptions, DriverFactory, ProxySource};
pub use cache::{Cache, CacheMode, CacheStorage, DontCache, FileCacheStorage};
pub use dyn_opt::Dyn;
pub use gc_proxy::{ProxySession, ProxyTimeline, Strategy, TimelineConfig};
pub use gc_stealth::WebRtcPolicy;
pub use gc_utils::{Error, ErrorKind, Format, Result};
pub use output::OutputSpec;
pub use requests::{Requests, RequestsOptions};
pub use runner::{AsyncQueue, AsyncResult};
#[cfg(feature = "postgres")]
pub use storage_sql::PostgresCacheStorage;
#[cfg(feature = "sqlite")]
pub use storage_sql::SqliteCacheStorage;
pub use task::{IntoTaskOutput, Task, TaskOptions, TaskOutput};
