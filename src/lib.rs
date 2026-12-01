//! zbmk: a benchmark framework for Wasm runtimes and any CLI. The crate root is an index; each
//! module owns one concept. The binary (`main.rs`) parses arguments, prints and writes files.

#[cfg(not(any(unix, windows)))]
compile_error!("zbmk supports macOS, Linux and Windows");

pub mod adapter;
pub mod config;
pub mod error;
pub mod html;
pub mod interactive;
pub mod load;
pub mod measure;
pub mod n2n;
pub mod provenance;
pub mod report;
pub mod runner;
pub mod stats;
pub(crate) mod sys;
pub mod units;
pub mod verify;
#[cfg(windows)]
pub(crate) mod win;

pub use error::{Error, Result};
