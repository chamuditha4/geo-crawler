//! geo-crawler core: cache, error logs, output and the `@task` runner
//! (Phase 1). Browser and request runners arrive in later phases.

pub mod cache;
pub mod dyn_opt;
pub mod error_logs;
pub mod output;
pub mod par;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub mod storage_sql;
pub mod task;

pub use cache::{Cache, CacheMode, CacheStorage, DontCache, FileCacheStorage};
pub use dyn_opt::Dyn;
pub use gc_utils::{Error, ErrorKind, Format, Result};
pub use output::OutputSpec;
#[cfg(feature = "postgres")]
pub use storage_sql::PostgresCacheStorage;
#[cfg(feature = "sqlite")]
pub use storage_sql::SqliteCacheStorage;
pub use task::{AsyncQueue, AsyncResult, IntoTaskOutput, Task, TaskOptions, TaskOutput};
