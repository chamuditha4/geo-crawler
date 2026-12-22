//! Proxy layer (Phase 4): local auth-forwarding proxy, exit-IP geo lookup and the Proxy Timeline.

pub mod fetch;
pub mod forward;
pub mod geo;
pub mod timeline;
pub mod upstream;

pub use forward::LocalProxy;
pub use geo::GeoInfo;
pub use timeline::{
    HealthCheck, Lease, ProxySession, ProxySpec, ProxyStats, ProxyTimeline, Strategy,
    TimelineConfig,
};
pub use upstream::{Scheme, Upstream};
