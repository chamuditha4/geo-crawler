//! Shared utilities for geo-crawler: the error type, environment flags,
//! Python-compatible JSON serialisation and the `bt` file-output helpers.

pub mod bt;
pub mod env;
pub mod error;
pub mod formats;
pub mod prompt;
pub mod py_json;
#[cfg(feature = "s3")]
pub mod s3;

pub use error::{Error, ErrorKind, Result};
pub use formats::Format;
pub use py_json::{py_float_repr, py_json_dumps, py_json_dumps_indent};
