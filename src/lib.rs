//! Affine client boundary for externally owned native PGlite generations.
//!
//! This crate owns the Rust process-session lifecycle boundary. It deliberately
//! does not expose process, driver, output, Postgres, Emscripten, wasm2c, or
//! generated PGlite authority across its public API.

use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

#[cfg(unix)]
mod broker_protocol;
#[cfg(unix)]
mod bundle;
#[cfg(unix)]
mod native_session;
#[cfg(unix)]
mod plugin;

pub type PgliteResult<T> = Result<T, PgliteError>;

pub mod plugin_abi {
    /// The hard-cut durable-session ABI. Version 2 is never admitted.
    pub const LIBPGLITE_PLUGIN_ABI_VERSION: u32 = 3;

    /// One contract-owned inventory. It contains only opaque, consuming
    /// session operations; raw buffer/status and blind lifecycle symbols are
    /// intentionally absent.
    pub const LIBPGLITE_PLUGIN_ABI_V3_SYMBOLS: &str = include_str!("../abi/plugin-v3.symbols");
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PgliteConfig {
    pub host_id: String,
    pub data_dir: PathBuf,
    pub user: String,
    pub database: String,
    pub environment: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PgliteBackendOutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PgliteBackendOutputRecord {
    pub stream: PgliteBackendOutputStream,
    pub phase: String,
    pub text: String,
}

impl PgliteBackendOutputRecord {
    pub fn new(
        stream: PgliteBackendOutputStream,
        phase: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            stream,
            phase: phase.into(),
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PgliteBackendOutputLedger {
    pub records: Vec<PgliteBackendOutputRecord>,
}

impl PgliteBackendOutputLedger {
    pub fn empty() -> Self {
        Self {
            records: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn push(&mut self, record: PgliteBackendOutputRecord) {
        self.records.push(record);
    }

    pub fn extend(&mut self, records: impl IntoIterator<Item = PgliteBackendOutputRecord>) {
        self.records.extend(records);
    }
}

impl PgliteConfig {
    pub fn new(host_id: impl Into<String>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            host_id: host_id.into(),
            data_dir: data_dir.into(),
            user: "postgres".to_string(),
            database: "postgres".to_string(),
            environment: Vec::new(),
        }
    }

    pub fn with_user(mut self, user: impl Into<String>) -> Self {
        self.user = user.into();
        self
    }

    pub fn with_database(mut self, database: impl Into<String>) -> Self {
        self.database = database.into();
        self
    }

    pub fn with_environment(
        mut self,
        environment: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        self.environment = environment
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        self
    }

    pub fn validate(&self) -> PgliteResult<()> {
        if self.host_id.trim().is_empty() {
            return Err(PgliteError::config("host id is empty"));
        }
        if self.user.trim().is_empty() {
            return Err(PgliteError::config("database user is empty"));
        }
        if self.database.trim().is_empty() {
            return Err(PgliteError::config("database name is empty"));
        }
        if self.data_dir.as_os_str().is_empty() {
            return Err(PgliteError::config("data directory is empty"));
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PgliteError {
    #[error("PGlite configuration error: {message}")]
    Config { message: String },
    #[error("PGlite initialization failed: {message}")]
    Initialize { message: String },
    #[error("PGlite protocol execution failed: {message}")]
    Protocol { message: String },
    #[error("PGlite retirement failed: {message}")]
    Retirement { message: String },
    #[error("PGlite session is not active")]
    SessionInactive,
}

impl PgliteError {
    pub fn config(message: impl Into<String>) -> Self {
        Self::Config {
            message: message.into(),
        }
    }

    pub fn initialize(message: impl Into<String>) -> Self {
        Self::Initialize {
            message: message.into(),
        }
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::Protocol {
            message: message.into(),
        }
    }

    pub fn retirement(message: impl Into<String>) -> Self {
        Self::Retirement {
            message: message.into(),
        }
    }
}
