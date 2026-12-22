//! geo-crawler: a Rust port of Botasaurus. Users only need `use geocrawler::prelude::*;`.

pub use gc_core as core;
pub use gc_utils::{bt, env, py_json_dumps, Error, ErrorKind, Format, Result};

pub mod prelude {
    pub use gc_core::{
        Cache, CacheMode, CacheStorage, DontCache, Dyn, FileCacheStorage, OutputSpec, Task,
        TaskOptions,
    };
    pub use gc_utils::{bt, Error, ErrorKind, Format, Result};
    pub use serde_json::{json, Value};
}
