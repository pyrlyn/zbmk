//! The library's error type: one enum, so a caller can tell which stage failed (reading,
//! parsing, schema validation, process control) without parsing a message.

use std::path::PathBuf;

use thiserror::Error;

/// Every error the zbmk library returns.
#[derive(Debug, Error)]
pub enum Error {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: unsupported config extension; use .toml (human) or .json (agent)")]
    UnknownFormat { path: PathBuf },
    #[error("{path}: TOML parse error: {message}")]
    Toml { path: PathBuf, message: String },
    #[error("{path}: JSON parse error: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("{path}: does not match the zbmk suite schema:\n  {}", .errors.join("\n  "))]
    Schema { path: PathBuf, errors: Vec<String> },
    #[error("{path}: {message}")]
    Invalid { path: PathBuf, message: String },
    #[error("cannot start {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("waiting for {program} failed: {source}")]
    Wait {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot inspect processes: {0}")]
    System(String),
    #[error("internal schema error: {0}")]
    InternalSchema(String),
    #[error("cannot serialize: {0}")]
    Serialize(#[source] serde_json::Error),
}

/// Result alias for the library.
pub type Result<T> = std::result::Result<T, Error>;
