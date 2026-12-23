//! Server/UI/API parity with `botasaurus_server`: scraper registry, task queue, SQLite, REST API (axum). The REST contract is what
//! the Botasaurus UI and the `botasaurus_api` client talk to, so both work against this server unchanged.

pub mod api;
pub mod casefy;
pub mod controls;
pub mod db;
pub mod error;
pub mod executor;
pub mod filters;
pub mod model;
pub mod results;
pub mod scraper;
pub mod server;
pub mod sorts;
pub mod views;

pub use api::router;
pub use controls::{Controls, NodeControls, Passthrough, Validation};
pub use filters::Filter;
pub use scraper::{ScraperSpec, ScraperType};
pub use server::{Server, Shared};
pub use sorts::Sort;
pub use views::{View, ViewField};
