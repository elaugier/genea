//! Extension protocol, manifest validation and process host.
//!
//! Extensions are separate programs speaking newline-delimited JSON-RPC 2.0
//! over stdio. Loading a manifest never executes code; starting a process
//! requires explicit approval.

#![forbid(unsafe_code)]

pub mod error;
pub mod host;
pub mod manifest;
pub mod protocol;

pub use error::{ExtensionError, ExtensionResult};
pub use host::ExtensionHost;
pub use manifest::{ExtensionManifest, PROTOCOL_VERSION, Permission, TrustDecision};
pub use protocol::{
    ErrorResponse, ExtensionInfo, InitializeResult, RpcError, ToolCallResult, ToolContent,
    ToolDefinition,
};
