//! Chrome launcher and Driver (Phase 2): navigation, selectors, click/type, JS, cookies,
//! screenshots and reliable shutdown. Python: `botasaurus_driver`.

pub mod config;
pub mod driver;
pub mod element;
pub mod hints;
pub mod http;
pub mod launch;
pub mod paths;
pub mod tab;

pub use config::{DriverConfig, UserAgent, WindowSize};
pub use driver::{Driver, Wait};
pub use element::Element;
pub use tab::Tab;
