//! geo-crawler: a Rust port of Botasaurus. Users only need `use geocrawler::prelude::*;`.

pub use gc_core as core;
pub use gc_driver::driver::GetOptions;
pub use gc_driver::{CloudflareMode, CloudflareTimings, Opponent};
/// Python: `botasaurus_server` (REST API + task queue for the Botasaurus UI and `botasaurus_api`).
pub use gc_server as server;
pub use gc_utils::{bt, env, py_json_dumps, Error, ErrorKind, Format, Result};
pub use gc_utils::{cl, links, soupify, LocalStorage, Soup};

pub use gc_macros::{browser, request, task};

pub mod blocking;

pub mod prelude {
    pub use gc_core::{
        Browser, BrowserOptions, Cache, CacheMode, CacheStorage, DontCache, Dyn, FileCacheStorage,
        OutputSpec, ProxySession, ProxySource, ProxyTimeline, Requests, RequestsOptions, Strategy,
        Task, TaskOptions, TaskOutput, TimelineConfig, WebRtcPolicy,
    };
    pub use gc_driver::{
        Driver, DriverConfig, DriverResponse, Element, HumanProfile, IdleStyle, PageResponse,
        Profile, Profiles, Rect, RequestOpts, Responses, ScrollStyle, SelectBy, Tab, TypingStyle,
        UserAgent, Wait, WindowSize,
    };
    pub use gc_macros::{browser, request, task};
    pub use gc_request::{BrowserKind, IPUtils, Os, Request, Response, Sitemap};
    pub use gc_utils::{bt, Error, ErrorKind, Format, Result};
    pub use serde_json::{json, Value};
}
